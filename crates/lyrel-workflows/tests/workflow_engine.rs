use std::collections::BTreeMap;

use lyrel_workflows::conflict::SubjectConflictPolicy;
use lyrel_workflows::duration::parse_duration_str;
use lyrel_workflows::expression::{
    BinaryOperator, ExprNode, ExprPath, ExpressionContext, GateEvalState, StepEvalState,
    SubjectEvalState, evaluate_expression, evaluate_string_expression, parse_expression,
    parse_template_expression,
};
use serde_json::{Value, json};

fn empty_ctx() -> ExpressionContext {
    ExpressionContext {
        event: json!({}),
        prompt: String::new(),
        inputs: BTreeMap::new(),
        subject: SubjectEvalState {
            key: None,
            data: serde_json::Map::new(),
        },
        steps: BTreeMap::new(),
        gate: GateEvalState {
            choice: None,
            note: None,
            actor: None,
        },
        values: BTreeMap::new(),
        execution_id: None,
    }
}

#[test]
fn duration_parses_valid_units_and_rejects_invalid() {
    assert_eq!(parse_duration_str("250ms").unwrap(), 250);
    assert_eq!(parse_duration_str("30s").unwrap(), 30_000);
    assert_eq!(parse_duration_str("15m").unwrap(), 900_000);
    assert_eq!(parse_duration_str("2h").unwrap(), 7_200_000);
    assert_eq!(parse_duration_str("14d").unwrap(), 1_209_600_000);

    for bad in [
        "0s",
        "05s",
        "-5s",
        "1.5h",
        "3w",
        "",
        "abc",
        "999999999999999999d",
    ] {
        assert!(parse_duration_str(bad).is_err(), "expected error for {bad}");
    }
}

#[test]
fn conflict_policy_serde_and_default_match_contract() {
    assert_eq!(
        SubjectConflictPolicy::default(),
        SubjectConflictPolicy::Ignore
    );
    let cases = [
        (SubjectConflictPolicy::Signal, "\"signal\""),
        (SubjectConflictPolicy::Queue, "\"queue\""),
        (SubjectConflictPolicy::Ignore, "\"ignore\""),
        (SubjectConflictPolicy::CancelPrevious, "\"cancel_previous\""),
    ];
    for (variant, expected_json) in cases {
        let encoded = serde_json::to_string(&variant).unwrap();
        assert_eq!(encoded, expected_json);
        let decoded: SubjectConflictPolicy = serde_json::from_str(expected_json).unwrap();
        assert_eq!(decoded, variant);
    }
}

#[test]
fn expr_precedence_and_nullish_semantics_match_paseo() {
    // ?? (1) < || (2) < && (3) < ==/!= (4); ! prefix
    let expr = parse_expression("inputs.a ?? inputs.b || inputs.c && inputs.d == 42").unwrap();
    match &expr {
        ExprNode::Binary {
            operator: BinaryOperator::Nullish,
            left,
            right,
        } => {
            assert!(matches!(left.as_ref(), ExprNode::Path { .. }));
            assert!(matches!(
                right.as_ref(),
                ExprNode::Binary {
                    operator: BinaryOperator::Or,
                    ..
                }
            ));
        }
        other => panic!("unexpected AST root: {other:?}"),
    }

    let mut ctx = empty_ctx();
    ctx.inputs.insert("a".into(), Value::Null);
    ctx.inputs.insert("b".into(), json!(false));
    ctx.inputs.insert("c".into(), json!(true));
    ctx.inputs.insert("d".into(), json!(42));
    assert_eq!(evaluate_expression(&expr, &ctx).unwrap(), json!(true));

    // ?? only falls back on null, not false/0/""
    let nullish_false = parse_expression("inputs.b ?? 'fallback'").unwrap();
    assert_eq!(
        evaluate_expression(&nullish_false, &ctx).unwrap(),
        json!(false)
    );
    ctx.inputs.insert("zero".into(), json!(0));
    let nullish_zero = parse_expression("inputs.zero ?? 99").unwrap();
    assert_eq!(evaluate_expression(&nullish_zero, &ctx).unwrap(), json!(0));
    ctx.inputs.insert("empty".into(), json!(""));
    let nullish_empty = parse_expression("inputs.empty ?? 'fallback'").unwrap();
    assert_eq!(
        evaluate_expression(&nullish_empty, &ctx).unwrap(),
        json!("")
    );

    // Negation
    let not_expr = parse_expression("!inputs.b").unwrap();
    assert_eq!(evaluate_expression(&not_expr, &ctx).unwrap(), json!(true));
}

#[test]
fn expr_namespaces_aliases_and_template_typing() {
    let mut ctx = empty_ctx();
    ctx.event = json!({ "pr": { "number": 77 }, "title": "Fix bug" });
    ctx.prompt = "Run checks".into();
    ctx.inputs.insert("count".into(), json!(5));
    ctx.inputs.insert("enabled".into(), json!(true));
    ctx.subject = SubjectEvalState {
        key: Some("repo#77".into()),
        data: serde_json::from_value(json!({ "owner": "lyrel" })).unwrap(),
    };
    ctx.steps.insert(
        "review".into(),
        StepEvalState {
            outcome: Some("approved".into()),
            outputs: Some(serde_json::from_value(json!({ "score": 9 })).unwrap()),
            attempts: 2,
        },
    );
    ctx.gate = GateEvalState {
        choice: Some("ship".into()),
        note: Some("lgtm".into()),
        actor: Some("alice".into()),
    };
    ctx.execution_id = Some("exec-123".into());
    ctx.values.insert(
        "summary".into(),
        parse_template_expression("PR #${{ paseo.context.pr.number }}").unwrap(),
    );

    // Aliases normalize to canonical ExprPath namespaces.
    assert_eq!(
        parse_expression("paseo.context.pr.number").unwrap(),
        ExprNode::Path {
            path: ExprPath::Event {
                path: vec!["pr".into(), "number".into()],
            }
        }
    );
    assert_eq!(
        parse_expression("paseo.inputs.count").unwrap(),
        ExprNode::Path {
            path: ExprPath::Inputs {
                name: "count".into(),
            }
        }
    );
    assert_eq!(
        parse_expression("paseo.execution.id").unwrap(),
        ExprNode::Path {
            path: ExprPath::ExecutionId,
        }
    );

    // Single interpolation preserves typed value; plain string is literal.
    let single_num = parse_template_expression("${{ inputs.count }}").unwrap();
    assert_eq!(evaluate_expression(&single_num, &ctx).unwrap(), json!(5));
    let single_bool = parse_template_expression("{{ inputs.enabled }}").unwrap();
    assert_eq!(
        evaluate_expression(&single_bool, &ctx).unwrap(),
        json!(true)
    );
    let plain = parse_template_expression("plain text").unwrap();
    assert_eq!(
        plain,
        ExprNode::Literal {
            value: json!("plain text")
        }
    );

    // All 8 namespaces resolve cleanly.
    let mixed = parse_template_expression(
        "${{ values.summary }}|${{ subject.key }}|${{ subject.data.owner }}|${{ steps.review.outcome }}|${{ steps.review.attempts }}|${{ steps.review.outputs.score }}|${{ gate.choice }}|${{ gate.note }}|${{ gate.actor }}|${{ paseo.execution.id }}|${{ paseo.prompt }}",
    )
    .unwrap();
    assert_eq!(
        evaluate_string_expression(&mixed, &ctx).unwrap(),
        "PR #77|repo#77|lyrel|approved|2|9|ship|lgtm|alice|exec-123|Run checks"
    );

    // Cyclic values reference errors cleanly instead of overflowing.
    ctx.values
        .insert("loop_a".into(), parse_expression("values.loop_b").unwrap());
    ctx.values
        .insert("loop_b".into(), parse_expression("values.loop_a").unwrap());
    assert!(evaluate_expression(&parse_expression("values.loop_a").unwrap(), &ctx).is_err());
}

#[test]
fn ir_strict_serde_rejects_timeout_on_agent_and_sleep_and_accepts_timed_steps() {
    use lyrel_workflows::ir::WorkflowIR;

    let agent_with_timeout = json!({
        "version": 1,
        "id": "bad-agent",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "a",
        "states": {
            "a": {
                "kind": "agent",
                "id": "a",
                "prompt": { "kind": "literal", "value": "hi" },
                "timeoutMs": 5000,
                "on": { "ok": { "terminal": "done" } }
            }
        }
    });
    assert!(serde_json::from_value::<WorkflowIR>(agent_with_timeout).is_err());

    let agent_with_on_timeout = json!({
        "version": 1,
        "id": "bad-agent-route",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "a",
        "states": {
            "a": {
                "kind": "agent",
                "id": "a",
                "prompt": { "kind": "literal", "value": "hi" },
                "onTimeout": { "terminal": "failed" },
                "on": { "ok": { "terminal": "done" } }
            }
        }
    });
    assert!(serde_json::from_value::<WorkflowIR>(agent_with_on_timeout).is_err());

    let sleep_with_on_timeout = json!({
        "version": 1,
        "id": "bad-sleep",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "s",
        "states": {
            "s": {
                "kind": "sleep",
                "id": "s",
                "durationMs": 1000,
                "onTimeout": { "terminal": "failed" },
                "on": { "done": { "terminal": "done" } }
            }
        }
    });
    assert!(serde_json::from_value::<WorkflowIR>(sleep_with_on_timeout).is_err());

    let timed_gate = json!({
        "version": 1,
        "id": "ok-gate",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "g",
        "states": {
            "g": {
                "kind": "gate",
                "id": "g",
                "title": { "kind": "literal", "value": "Approve?" },
                "choices": [{ "id": "yes", "label": "Yes" }],
                "timeoutMs": 60000,
                "onTimeout": { "terminal": "cancelled" },
                "on": { "yes": { "terminal": "done" } }
            }
        }
    });
    let parsed: WorkflowIR = serde_json::from_value(timed_gate).unwrap();
    assert_eq!(parsed.version, 1);
    assert_eq!(parsed.states.len(), 1);

    // Reject unknown top-level field (strict mode).
    let extra_field = json!({
        "version": 1,
        "id": "extra",
        "enabled": true,
        "on": {},
        "initial": "s",
        "extra": 123,
        "states": {
            "s": {
                "kind": "sleep",
                "id": "s",
                "durationMs": 1000,
                "on": { "done": { "terminal": "done" } }
            }
        }
    });
    assert!(serde_json::from_value::<WorkflowIR>(extra_field).is_err());
}

#[test]
fn engine_results_never_consult_on_or_wildcard() {
    use lyrel_workflows::ir::{StepIR, TerminalStatus, TerminalTargetIR};
    use lyrel_workflows::outcomes::{EngineResult, StepEnding};
    use lyrel_workflows::routes::{TransitionResolution, resolve_transition};

    let gate: StepIR = serde_json::from_value(json!({
        "kind": "gate",
        "id": "g",
        "title": { "kind": "literal", "value": "Confirm" },
        "choices": [{ "id": "approve", "label": "Approve" }],
        "timeoutMs": 5000,
        "on": {
            "approve": { "terminal": "done" },
            "*": { "terminal": "done", "reason": "wildcard-should-never-fire" }
        }
    }))
    .unwrap();
    let mut states = BTreeMap::new();
    states.insert("g".into(), gate);
    let loops = BTreeMap::new();

    // Wildcard handles unknown business outcomes.
    let business = resolve_transition(&states, "g", &StepEnding::Outcome("other".into()), &loops);
    assert!(matches!(
        business,
        TransitionResolution::Terminal(TerminalTargetIR {
            terminal: TerminalStatus::Done,
            ..
        })
    ));

    // EngineResult variants MUST NOT fall back to `on` or `*`.
    for result in [
        EngineResult::TimedOut,
        EngineResult::Skipped,
        EngineResult::MaxLoopsExceeded,
    ] {
        let resolved = resolve_transition(&states, "g", &StepEnding::EngineResult(result), &loops);
        assert!(
            matches!(resolved, TransitionResolution::Unhandled { .. }),
            "expected Unhandled for {result:?}, got {resolved:?}"
        );
    }
}

#[test]
fn validator_enforces_cycle_safety_outcome_rules_and_open_route_warnings() {
    use lyrel_workflows::ir::WorkflowIR;
    use lyrel_workflows::validator::{DiagnosticSeverity, validate_workflow_ir};

    // 1. Guarded loop (maxLoops >= 1 && non-self onMaxLoopsExceeded) is accepted.
    let guarded: WorkflowIR = serde_json::from_value(json!({
        "version": 1,
        "id": "guarded-loop",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "work",
        "states": {
            "work": {
                "kind": "agent",
                "id": "work",
                "prompt": { "kind": "literal", "value": "work" },
                "outcomes": [{ "id": "ok" }, { "id": "retry" }],
                "maxLoops": 3,
                "onMaxLoopsExceeded": { "next": "give_up" },
                "on": {
                    "ok": { "terminal": "done" },
                    "retry": { "next": "check" }
                }
            },
            "check": {
                "kind": "gate",
                "id": "check",
                "title": { "kind": "literal", "value": "retry?" },
                "choices": [{ "id": "again", "label": "Again" }],
                "on": { "again": { "next": "work" } }
            },
            "give_up": {
                "kind": "sleep",
                "id": "give_up",
                "durationMs": 100,
                "on": { "done": { "terminal": "failed" } }
            }
        }
    }))
    .unwrap();
    let report = validate_workflow_ir(&guarded, None);
    assert!(
        report.is_ok(),
        "unexpected errors: {:?}",
        report.errors().collect::<Vec<_>>()
    );

    // 2. Unguarded loop is rejected with cycle path diagnostic.
    let unguarded: WorkflowIR = serde_json::from_value(json!({
        "version": 1,
        "id": "unguarded-loop",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "a",
        "states": {
            "a": {
                "kind": "agent",
                "id": "a",
                "prompt": { "kind": "literal", "value": "a" },
                "on": { "ok": { "next": "b" } }
            },
            "b": {
                "kind": "agent",
                "id": "b",
                "prompt": { "kind": "literal", "value": "b" },
                "on": { "ok": { "next": "a" } }
            }
        }
    }))
    .unwrap();
    let report = validate_workflow_ir(&unguarded, None);
    assert!(!report.is_ok());
    assert!(
        report
            .errors()
            .any(|d| d.code == "UNGUARDED_CYCLE" && d.message.contains("->"))
    );

    // 3. Self-looping onMaxLoopsExceeded is rejected.
    let self_exceed: WorkflowIR = serde_json::from_value(json!({
        "version": 1,
        "id": "self-exceed",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "a",
        "states": {
            "a": {
                "kind": "agent",
                "id": "a",
                "prompt": { "kind": "literal", "value": "a" },
                "maxLoops": 2,
                "onMaxLoopsExceeded": { "next": "a" },
                "on": { "ok": { "terminal": "done" } }
            }
        }
    }))
    .unwrap();
    let report = validate_workflow_ir(&self_exceed, None);
    assert!(
        report
            .errors()
            .any(|d| d.code == "SELF_LOOP_MAX_LOOPS_EXCEEDED")
    );

    // 4. Reject '*' as declared outcome and duplicate outcomes.
    let bad_outcomes: WorkflowIR = serde_json::from_value(json!({
        "version": 1,
        "id": "bad-outcomes",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "a",
        "states": {
            "a": {
                "kind": "agent",
                "id": "a",
                "prompt": { "kind": "literal", "value": "a" },
                "outcomes": [{ "id": "*" }, { "id": "ok" }, { "id": "ok" }],
                "on": { "ok": { "terminal": "done" } }
            }
        }
    }))
    .unwrap();
    let report = validate_workflow_ir(&bad_outcomes, None);
    assert!(report.errors().any(|d| d.code == "RESERVED_OUTCOME_NAME"));
    assert!(report.errors().any(|d| d.code == "DUPLICATE_OUTCOME"));

    // 5. Open-outcome step (wait_workflow) emits structured WARNING when on.timeout/on.skipped used.
    let open_warn: WorkflowIR = serde_json::from_value(json!({
        "version": 1,
        "id": "open-warn",
        "enabled": true,
        "on": { "manual": {} },
        "initial": "w",
        "states": {
            "w": {
                "kind": "wait_workflow",
                "id": "w",
                "workflow": "child",
                "outputKey": { "kind": "literal", "value": "k" },
                "when": { "kind": "literal", "value": true },
                "timeoutMs": 5000,
                "on": {
                    "timeout": { "terminal": "failed" },
                    "skipped": { "terminal": "cancelled" },
                    "done": { "terminal": "done" }
                }
            }
        }
    }))
    .unwrap();
    let report = validate_workflow_ir(&open_warn, None);
    assert!(
        report.is_ok(),
        "warnings must not fail validation: {:?}",
        report.errors().collect::<Vec<_>>()
    );
    assert!(
        report.diagnostics.iter().any(|d| {
            d.severity == DiagnosticSeverity::Warning && d.path.ends_with(".on.timeout")
        })
    );
    assert!(
        report.diagnostics.iter().any(|d| {
            d.severity == DiagnosticSeverity::Warning && d.path.ends_with(".on.skipped")
        })
    );
}

#[test]
fn yaml_compiler_supports_multistate_hub_shorthand_aliases_and_diagnostics() {
    use lyrel_workflows::ir::StepIR;
    use lyrel_workflows::validator::DiagnosticSeverity;
    use lyrel_workflows::yaml::compile_workflow_yaml;

    // 1. Multi-state workflow mixing snake_case, camelCase, aliases, and all 5 step kinds.
    let multi_yaml = r##"
id: pr-pipeline
on:
  github.pull_request.opened:
    connection: main-gh
    filters:
      draft: false
subject:
  key: "pr-${{ event.number }}"
max_runtime: 2h
initial: triage
states:
  triage:
    kind: agent
    if: "inputs.enabled ?? true"
    maxLoops: 2
    onMaxLoopsExceeded: failed
    prompt:
      - text: "Review PR ${{ event.number }}"
      - text: "Check tests."
    outputs:
      - type: comment
        max: 1
        required: true
    outcomes: [ok, needs_wait]
    on:
      ok: approve
      needs_wait: wait_ci
  wait_ci:
    kind: wait.workflow
    workflow: ci-check
    correlation_key: "${{ subject.key }}"
    dispatchIfMissing: true
    timeout: 15m
    onTimeout: failed
    on:
      passed: notify
      failed: failed
  notify:
    kind: slack.post_message
    input:
      channel: "#eng"
      text: "PR ${{ event.number }} ready"
    timeout: 30s
    on_timeout: failed
    on:
      ok: approve
  approve:
    kind: gate
    title: "Ship PR ${{ event.number }}?"
    recommended: ship
    choices:
      - id: ship
        label: Ship
      - id: hold
        label: Hold
    timeout: 1d
    on_timeout: cancelled
    on:
      ship: cooldown
      hold: failed
  cooldown:
    kind: sleep
    duration: 5s
    on:
      done: succeeded
"##;
    let compiled = compile_workflow_yaml(multi_yaml).unwrap();
    assert_eq!(compiled.ir.id, "pr-pipeline");
    assert_eq!(compiled.ir.max_runtime_ms, Some(7_200_000));
    // Default subject conflict policy is ignore when omitted.
    assert_eq!(
        compiled.ir.subject.as_ref().unwrap().on_conflict,
        SubjectConflictPolicy::Ignore
    );
    assert!(matches!(compiled.ir.states["triage"], StepIR::Agent(_)));
    assert!(matches!(
        compiled.ir.states["wait_ci"],
        StepIR::WaitWorkflow(_)
    ));
    assert!(matches!(
        compiled.ir.states["notify"],
        StepIR::Integration(_)
    ));
    assert!(matches!(compiled.ir.states["approve"], StepIR::Gate(_)));
    assert!(matches!(compiled.ir.states["cooldown"], StepIR::Sleep(_)));

    // Confirm prompt array joined with \n and aliases mapped properly.
    if let StepIR::Agent(agent) = &compiled.ir.states["triage"] {
        assert!(agent.when.is_some());
        assert_eq!(agent.max_loops, Some(2));
        assert!(
            agent
                .allow_outputs
                .as_ref()
                .unwrap()
                .contains_key("comment")
        );
    } else {
        panic!("expected agent step");
    }
    if let StepIR::Integration(intg) = &compiled.ir.states["notify"] {
        assert_eq!(intg.integration, "slack");
        assert_eq!(intg.step, "post_message");
        assert_eq!(intg.timeout_ms, Some(30_000));
    } else {
        panic!("expected integration step");
    }

    // 2. Single-state Hub trigger shorthand (`name` + `on` + `run`, default `on.ok -> done`).
    let hub_yaml = r#"
name: daily-summary
on:
  schedule.cron:
    recurrence:
      start: "2026-01-01T09:00:00Z"
      rule: "FREQ=DAILY"
run:
  prompt: "Summarize yesterday's activity."
"#;
    let hub = compile_workflow_yaml(hub_yaml).unwrap();
    assert_eq!(hub.ir.id, "daily-summary");
    assert_eq!(hub.ir.initial, "run");
    assert!(hub.ir.enabled);
    assert_eq!(hub.ir.states.len(), 1);
    let run_step = &hub.ir.states["run"];
    assert_eq!(
        run_step.on()["ok"].as_terminal().unwrap().terminal,
        lyrel_workflows::ir::TerminalStatus::Done
    );

    // 3. Reject mutual exclusion of `run` and `states`/`steps`.
    let both = r#"
id: bad-both
on: { manual: {} }
initial: s
run:
  prompt: "a"
states:
  s:
    kind: sleep
    duration: 1s
    on: { done: done }
"#;
    let err = compile_workflow_yaml(both).unwrap_err();
    assert!(
        err.iter()
            .any(|d| d.code == "MUTUALLY_EXCLUSIVE_RUN_AND_STATES")
    );

    // 4. Reject `on_timeout` on `agent` and `sleep`.
    let untimed_agent = r#"
id: bad-agent-timeout
on: { manual: {} }
run:
  prompt: "hi"
  onTimeout: failed
"#;
    let err = compile_workflow_yaml(untimed_agent).unwrap_err();
    assert!(
        err.iter()
            .any(|d| d.code == "UNTIMED_STEP_TIMEOUT" && d.path.contains("onTimeout"))
    );

    let untimed_sleep = r#"
id: bad-sleep-timeout
on: { manual: {} }
initial: s
states:
  s:
    kind: sleep
    duration: 1s
    on_timeout: failed
    on: { done: done }
"#;
    let err = compile_workflow_yaml(untimed_sleep).unwrap_err();
    assert!(
        err.iter()
            .any(|d| d.code == "UNTIMED_STEP_TIMEOUT" && d.path.contains("on_timeout"))
    );

    // 5. YAML syntax error reports line information.
    let bad_yaml = "id: broken\non: [\n";
    let err = compile_workflow_yaml(bad_yaml).unwrap_err();
    assert_eq!(err[0].severity, DiagnosticSeverity::Error);
    assert_eq!(err[0].code, "YAML_SYNTAX_ERROR");
    assert!(err[0].line.is_some());

    // 6. Unguarded cycle inside YAML surfaces validator error.
    let cycle_yaml = r#"
id: yaml-cycle
on: { manual: {} }
initial: a
steps:
  a:
    kind: agent
    prompt: "a"
    on: { ok: b }
  b:
    kind: agent
    prompt: "b"
    on: { ok: a }
"#;
    let err = compile_workflow_yaml(cycle_yaml).unwrap_err();
    assert!(err.iter().any(|d| d.code == "UNGUARDED_CYCLE"));
}

// ============================================================================
// Single pure in-memory test driver implementing WorkflowStore + WorkflowClock
// + WorkflowExecutor for black-box WorkflowMachine verification.
// ============================================================================

mod in_memory_driver {
    use std::collections::{BTreeMap, VecDeque};

    use lyrel_workflows::conflict::SubjectConflictPolicy;
    use lyrel_workflows::machine::WorkflowRunSnapshot;
    use lyrel_workflows::machine::{
        AcceptRunDecision, AcceptRunRequest, AgentExecutionRequest, AgentExecutionResult,
        GateRecord, GateStatus, IntegrationExecutionRequest, IntegrationExecutionResult,
        MachineError, PublishedOutputRecord, RunStatus, WorkflowClock, WorkflowExecutor,
        WorkflowStore,
    };
    use serde_json::{Map, Value};

    pub struct TestClock {
        pub now_ms: u64,
    }

    impl WorkflowClock for TestClock {
        fn now_ms(&self) -> u64 {
            self.now_ms
        }
    }

    #[derive(Default)]
    pub struct MemoryStore {
        counter: u64,
        runs: BTreeMap<String, WorkflowRunSnapshot>,
        gates: BTreeMap<String, GateRecord>,
        outputs: BTreeMap<(String, String), PublishedOutputRecord>,
        queues: BTreeMap<(String, String), VecDeque<String>>,
    }

    impl MemoryStore {
        fn active_run_for(
            &self,
            workflow_id: &str,
            subject_key: &str,
        ) -> Option<WorkflowRunSnapshot> {
            self.runs
                .values()
                .find(|r| {
                    r.workflow_id == workflow_id
                        && r.subject_key.as_deref() == Some(subject_key)
                        && matches!(
                            r.status,
                            RunStatus::Running | RunStatus::Waiting | RunStatus::Paused
                        )
                })
                .cloned()
        }

        fn make_run(&mut self, req: AcceptRunRequest, status: RunStatus) -> WorkflowRunSnapshot {
            let id = self.next_id("run");
            WorkflowRunSnapshot {
                id,
                workflow_id: req.workflow_id,
                status,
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
            }
        }
    }

    impl WorkflowStore for MemoryStore {
        fn next_id(&mut self, prefix: &str) -> String {
            self.counter += 1;
            format!("{prefix}-{}", self.counter)
        }

        fn accept_run(&mut self, req: AcceptRunRequest) -> Result<AcceptRunDecision, MachineError> {
            if let Some(subject_key) = req.subject_key.clone()
                && let Some(existing) = self.active_run_for(&req.workflow_id, &subject_key)
            {
                let policy = req.on_conflict.unwrap_or(SubjectConflictPolicy::Ignore);
                return match policy {
                    SubjectConflictPolicy::Ignore => Ok(AcceptRunDecision::Ignored { existing }),
                    SubjectConflictPolicy::Signal => Ok(AcceptRunDecision::Signal { existing }),
                    SubjectConflictPolicy::Queue => {
                        let queued = self.make_run(req.clone(), RunStatus::Queued);
                        let run_id = queued.id.clone();
                        self.runs.insert(run_id.clone(), queued.clone());
                        self.queues
                            .entry((req.workflow_id, subject_key))
                            .or_default()
                            .push_back(run_id);
                        Ok(AcceptRunDecision::Queued { run: queued })
                    }
                    SubjectConflictPolicy::CancelPrevious => {
                        let mut cancelled = existing;
                        cancelled.status = RunStatus::Cancelled;
                        cancelled.terminal_reason = Some("superseded_by_new_run".into());
                        cancelled.updated_at_ms = req.now_ms;
                        self.runs.insert(cancelled.id.clone(), cancelled.clone());
                        let replacement = self.make_run(req, RunStatus::Running);
                        self.runs
                            .insert(replacement.id.clone(), replacement.clone());
                        Ok(AcceptRunDecision::Replaced {
                            run: replacement,
                            cancelled: Box::new(cancelled),
                        })
                    }
                };
            }

            let run = self.make_run(req, RunStatus::Running);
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

        fn dequeue_next_run(
            &mut self,
            workflow_id: &str,
            subject_key: &str,
        ) -> Option<WorkflowRunSnapshot> {
            let queue = self
                .queues
                .get_mut(&(workflow_id.to_string(), subject_key.to_string()))?;
            let next_id = queue.pop_front()?;
            let run = self.runs.get_mut(&next_id)?;
            run.status = RunStatus::Running;
            Some(run.clone())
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
                    g.status == GateStatus::Open && workflow_id.is_none_or(|id| g.workflow_id == id)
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
            self.outputs.insert(
                (record.workflow_id.clone(), record.output_key.clone()),
                record,
            );
        }

        fn find_output(
            &self,
            workflow_id: &str,
            output_key: &str,
        ) -> Option<PublishedOutputRecord> {
            self.outputs
                .get(&(workflow_id.to_string(), output_key.to_string()))
                .cloned()
        }

        fn find_waiting_runs_for_output(&self, workflow_id: &str, output_key: &str) -> Vec<String> {
            self.runs
                .values()
                .filter(|r| {
                    r.status == RunStatus::Waiting
                        && r.attempts.last().is_some_and(|a| {
                            a.wait.as_ref().is_some_and(|w| {
                                matches!(
                                    w,
                                    lyrel_workflows::machine::WaitKind::WaitWorkflow {
                                        workflow_id: wid,
                                        output_key: ok,
                                        ..
                                    } if wid == workflow_id && ok == output_key
                                )
                            })
                        })
                })
                .map(|r| r.id.clone())
                .collect()
        }

        fn find_expired_waits(&self, now_ms: u64) -> Vec<String> {
            self.runs
                .values()
                .filter(|r| {
                    r.status == RunStatus::Waiting
                        && r.attempts.last().is_some_and(|a| {
                            a.wait
                                .as_ref()
                                .and_then(|w| w.wake_at_ms())
                                .is_some_and(|wake| wake <= now_ms)
                        })
                })
                .map(|r| r.id.clone())
                .collect()
        }
    }

    #[derive(Default)]
    pub struct FakeExecutor {
        pub agent_calls: Vec<AgentExecutionRequest>,
        pub integration_calls: Vec<IntegrationExecutionRequest>,
        pub cancelled_executions: Vec<(String, String)>,
        pub next_agent: Option<AgentExecutionResult>,
        pub next_integration: Option<IntegrationExecutionResult>,
    }

    impl WorkflowExecutor for FakeExecutor {
        fn start_agent(&mut self, request: AgentExecutionRequest) -> AgentExecutionResult {
            self.agent_calls.push(request.clone());
            self.next_agent
                .take()
                .unwrap_or(AgentExecutionResult::Completed {
                    outcome: Some("ok".into()),
                    output: Some(Map::from_iter([(
                        "promptSeen".into(),
                        Value::String(request.prompt),
                    )])),
                })
        }

        fn cancel_execution(&mut self, execution_id: &str, reason: &str) {
            self.cancelled_executions
                .push((execution_id.to_string(), reason.to_string()));
        }

        fn execute_integration(
            &mut self,
            request: IntegrationExecutionRequest,
        ) -> IntegrationExecutionResult {
            self.integration_calls.push(request);
            self.next_integration
                .take()
                .unwrap_or(IntegrationExecutionResult::Completed {
                    outcome: "ok".into(),
                    output: None,
                })
        }
    }
}

#[test]
fn state_machine_runs_all_five_step_types_and_isolates_engine_results() {
    use in_memory_driver::{FakeExecutor, MemoryStore, TestClock};
    use lyrel_workflows::machine::{
        AgentExecutionResult, IntegrationExecutionResult, RunStatus, StartWorkflowInput,
        WorkflowMachine,
    };
    use lyrel_workflows::yaml::compile_workflow_yaml;

    let child_yaml = r#"
id: ci-check
on: { manual: {} }
publish:
  key: "${{ inputs.key }}"
  payload:
    verdict: "passed"
initial: run_ci
states:
  run_ci:
    kind: agent
    prompt: "Run CI for ${{ inputs.key }}"
    on: { ok: done }
"#;
    let parent_yaml = r#"
id: full-flow
on: { manual: {} }
initial: triage
states:
  triage:
    kind: agent
    prompt: "Triage ${{ event.name }}"
    outcomes: [ok, wait]
    on:
      ok: notify
      wait: wait_ci
  wait_ci:
    kind: wait.workflow
    workflow: ci-check
    output_key: "${{ event.name }}"
    dispatch_if_missing: true
    inputs:
      key: "${{ event.name }}"
    timeout: 10s
    on_timeout: failed
    on:
      passed: notify
  notify:
    kind: slack.send
    input:
      msg: "Ready: ${{ steps.triage.outputs.promptSeen }}"
    on:
      ok: approve
  approve:
    kind: gate
    title: "Approve ${{ event.name }}"
    choices:
      - id: yes
        label: Yes
      - id: no
        label: No
    timeout: 5s
    on_timeout: cancelled
    on:
      yes: pause_step
      no: failed
  pause_step:
    kind: sleep
    duration: 2s
    on:
      done: done
"#;

    let mut machine = WorkflowMachine::new(
        MemoryStore::default(),
        TestClock { now_ms: 1_000 },
        FakeExecutor::default(),
    );
    machine
        .register_workflow(compile_workflow_yaml(child_yaml).unwrap().ir)
        .unwrap();
    machine
        .register_workflow(compile_workflow_yaml(parent_yaml).unwrap().ir)
        .unwrap();

    // Agent returns "wait" -> dispatches child ci-check -> child publishes synchronously ->
    // parent wakes, runs integration, opens gate!
    machine.executor_mut().next_agent = Some(AgentExecutionResult::Completed {
        outcome: Some("wait".into()),
        output: Some(serde_json::from_value(json!({ "promptSeen": "ok" })).unwrap()),
    });
    let run = machine
        .start(StartWorkflowInput {
            workflow_id: "full-flow".into(),
            subject_key: None,
            subject_data: serde_json::Map::new(),
            inputs: BTreeMap::new(),
            event_payload: json!({ "name": "feat-1" }),
            event_prompt: String::new(),
        })
        .unwrap();
    assert_eq!(run.status, RunStatus::Waiting);
    assert_eq!(run.current_state, "approve");
    assert_eq!(machine.executor().integration_calls.len(), 1);
    assert_eq!(
        machine.executor().integration_calls[0].input["msg"],
        json!("Ready: ok")
    );

    // Resolve gate -> enters sleep step (2s).
    let gate = machine.list_open_gates(Some("full-flow")).pop().unwrap();
    let run = machine
        .resolve_gate(&gate.id, "yes", Some("ship it"), Some("bob"))
        .unwrap();
    assert_eq!(run.status, RunStatus::Waiting);
    assert_eq!(run.current_state, "pause_step");

    // Advance clock past sleep duration and tick -> completes Done.
    machine.clock_mut().now_ms = 3_000;
    let woken = machine.tick().unwrap();
    assert_eq!(woken.len(), 1);
    assert_eq!(woken[0].status, RunStatus::Done);

    // Verify timeout / skipped NEVER match `*` wildcard at runtime.
    let no_engine_route_yaml = r#"
id: strict-engine-result
on: { manual: {} }
initial: g
states:
  g:
    kind: gate
    title: "Wait"
    when: "inputs.run ?? true"
    choices:
      - id: ok
        label: OK
    timeout: 1s
    on:
      "*": done
"#;
    machine
        .register_workflow(compile_workflow_yaml(no_engine_route_yaml).unwrap().ir)
        .unwrap();

    // Skipped case: when=false and no on_skipped -> MUST fail, NOT match `*`.
    let mut skip_inputs = BTreeMap::new();
    skip_inputs.insert("run".into(), json!(false));
    let skipped = machine
        .start(StartWorkflowInput {
            workflow_id: "strict-engine-result".into(),
            subject_key: None,
            subject_data: serde_json::Map::new(),
            inputs: skip_inputs,
            event_payload: json!({}),
            event_prompt: String::new(),
        })
        .unwrap();
    assert_eq!(skipped.status, RunStatus::Failed);
    assert!(
        skipped
            .terminal_reason
            .unwrap()
            .contains("no on_skipped route")
    );

    // Timed-out case: no on_timeout -> MUST fail, NOT match `*`.
    let waiting_gate = machine
        .start(StartWorkflowInput {
            workflow_id: "strict-engine-result".into(),
            subject_key: None,
            subject_data: serde_json::Map::new(),
            inputs: BTreeMap::new(),
            event_payload: json!({}),
            event_prompt: String::new(),
        })
        .unwrap();
    assert_eq!(waiting_gate.status, RunStatus::Waiting);
    machine.clock_mut().now_ms = 5_000;
    let woken = machine.tick().unwrap();
    let timed_out = woken.into_iter().find(|r| r.id == waiting_gate.id).unwrap();
    assert_eq!(timed_out.status, RunStatus::Failed);
    assert!(
        timed_out
            .terminal_reason
            .unwrap()
            .contains("no on_timeout route")
    );

    // Verify integration step suspension + timeout also respects engineResult.
    let intg_wait_yaml = r#"
id: intg-wait
on: { manual: {} }
initial: call
states:
  call:
    kind: ci.run
    timeout: 2s
    on_timeout: cancelled
    on:
      ok: done
"#;
    machine
        .register_workflow(compile_workflow_yaml(intg_wait_yaml).unwrap().ir)
        .unwrap();
    machine.executor_mut().next_integration = Some(IntegrationExecutionResult::Suspended {
        wait_key: "job-1".into(),
        timeout_ms: None,
    });
    let suspended = machine
        .start(StartWorkflowInput {
            workflow_id: "intg-wait".into(),
            subject_key: None,
            subject_data: serde_json::Map::new(),
            inputs: BTreeMap::new(),
            event_payload: json!({}),
            event_prompt: String::new(),
        })
        .unwrap();
    assert_eq!(suspended.status, RunStatus::Waiting);
    machine.clock_mut().now_ms = 8_000;
    let woken = machine.tick().unwrap();
    let cancelled = woken.into_iter().find(|r| r.id == suspended.id).unwrap();
    assert_eq!(cancelled.status, RunStatus::Cancelled);
}

#[test]
fn state_machine_enforces_guarded_loop_budget_and_all_four_conflict_policies() {
    use in_memory_driver::{FakeExecutor, MemoryStore, TestClock};
    use lyrel_workflows::machine::{
        AgentExecutionResult, RunStatus, StartWorkflowInput, WorkflowMachine,
    };
    use lyrel_workflows::yaml::compile_workflow_yaml;

    // 1. Guarded loop runs maxLoops=2 then takes on_max_loops_exceeded.
    let loop_yaml = r#"
id: bounded-loop
on: { manual: {} }
initial: step_a
states:
  step_a:
    kind: agent
    prompt: "Attempt"
    outcomes: [retry, ok]
    max_loops: 2
    on_max_loops_exceeded: failed
    on:
      retry: step_a
      ok: done
"#;
    let mut machine = WorkflowMachine::new(
        MemoryStore::default(),
        TestClock { now_ms: 0 },
        FakeExecutor::default(),
    );
    machine
        .register_workflow(compile_workflow_yaml(loop_yaml).unwrap().ir)
        .unwrap();
    // Keep agent running asynchronously so we can return "retry" each time.
    machine.executor_mut().next_agent = Some(AgentExecutionResult::Running {
        execution_id: "e1".into(),
    });
    let run = machine
        .start(StartWorkflowInput {
            workflow_id: "bounded-loop".into(),
            subject_key: None,
            subject_data: serde_json::Map::new(),
            inputs: BTreeMap::new(),
            event_payload: json!({}),
            event_prompt: String::new(),
        })
        .unwrap();
    assert_eq!(run.status, RunStatus::Waiting);
    machine.executor_mut().next_agent = Some(AgentExecutionResult::Running {
        execution_id: "e2".into(),
    });
    let run = machine.complete_agent(&run.id, "retry", None).unwrap();
    assert_eq!(run.status, RunStatus::Waiting);
    // Completing the 2nd attempt with "retry" hits max_loops=2 -> routes to failed!
    let run = machine.complete_agent(&run.id, "retry", None).unwrap();
    assert_eq!(run.status, RunStatus::Failed);

    // 2. All 4 SubjectConflictPolicy variants.
    for policy in ["ignore", "signal", "queue", "cancel_previous"] {
        let yaml = format!(
            r#"
id: wf-{policy}
on: {{ manual: {{}} }}
subject:
  key: "subj-1"
  on_conflict: {policy}
initial: hold
states:
  hold:
    kind: agent
    prompt: "hold"
    on: {{ ok: done }}
"#
        );
        let mut m = WorkflowMachine::new(
            MemoryStore::default(),
            TestClock { now_ms: 100 },
            FakeExecutor::default(),
        );
        m.register_workflow(compile_workflow_yaml(&yaml).unwrap().ir)
            .unwrap();

        m.executor_mut().next_agent = Some(AgentExecutionResult::Running {
            execution_id: "exec-1".into(),
        });
        let first = m
            .start(StartWorkflowInput {
                workflow_id: format!("wf-{policy}"),
                subject_key: None,
                subject_data: serde_json::Map::new(),
                inputs: BTreeMap::new(),
                event_payload: json!({}),
                event_prompt: String::new(),
            })
            .unwrap();
        assert_eq!(first.status, RunStatus::Waiting);

        m.executor_mut().next_agent = Some(AgentExecutionResult::Running {
            execution_id: "exec-2".into(),
        });
        let second = m
            .start(StartWorkflowInput {
                workflow_id: format!("wf-{policy}"),
                subject_key: None,
                subject_data: serde_json::Map::new(),
                inputs: BTreeMap::new(),
                event_payload: json!({ "signal": true }),
                event_prompt: String::new(),
            })
            .unwrap();

        match policy {
            "ignore" => {
                assert_eq!(second.id, first.id);
                assert_eq!(m.executor().agent_calls.len(), 1);
            }
            "signal" => {
                assert_eq!(second.id, first.id);
                assert_eq!(m.executor().agent_calls.len(), 1);
            }
            "queue" => {
                assert_ne!(second.id, first.id);
                assert_eq!(second.status, RunStatus::Queued);
                // Finishing first run automatically dequeues & starts second run!
                m.complete_agent(&first.id, "ok", None).unwrap();
                let dequeued = m.get_run(&second.id).unwrap();
                assert_eq!(dequeued.status, RunStatus::Waiting);
                assert_eq!(m.executor().agent_calls.len(), 2);
            }
            "cancel_previous" => {
                assert_ne!(second.id, first.id);
                assert_eq!(second.status, RunStatus::Waiting);
                let prev = m.get_run(&first.id).unwrap();
                assert_eq!(prev.status, RunStatus::Cancelled);
                assert_eq!(m.executor().cancelled_executions.len(), 1);
                assert_eq!(m.executor().cancelled_executions[0].0, "exec-1");
            }
            _ => unreachable!(),
        }
    }
}
