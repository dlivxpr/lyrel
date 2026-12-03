use crate::address::Context;
use crate::backend::mock::MockBackend;
use crate::commands::Outcome;
use crate::commands::test_support::human;
use crate::commands::test_support::mock;
use crate::commands::test_support::run_cli;
use lyrel_protocol::core::agent_hooks::HooksState;
use lyrel_protocol::daemon::control::CONTROL_VERSION;
use lyrel_protocol::daemon::control::ReplyOk;
use lyrel_protocol::daemon::protocol::PROTOCOL_VERSION;

fn doctor_backend() -> MockBackend {
    use lyrel_protocol::daemon::control::ServerStatus;

    let mut backend = mock();
    backend.replies.push_back(ReplyOk::Status(ServerStatus {
        pid: 4242,
        uptime_secs: 61,
        panes: 3,
        control_version: CONTROL_VERSION,
        protocol_version: PROTOCOL_VERSION,
        build: "26.7.5".into(),
        socket: "127.0.0.1:5555".into(),
    }));
    backend.replies.push_back(ReplyOk::Routes(Vec::new()));
    backend
}

#[test]
fn doctor_reports_the_injected_context_and_the_server_half() {
    let out = human(run_cli(
        &["lyrel", "doctor"],
        &Context::default(),
        &mut doctor_backend(),
    ));
    assert!(out.contains("LYREL_CONFIG_DIR"), "{out}");
    assert!(out.contains("missing"), "{out}");
    assert!(out.contains("dialect"), "{out}");
    assert!(
        out.contains(&format!("control v{CONTROL_VERSION}")),
        "{out}"
    );
    assert!(out.contains("pid 4242"), "{out}");
    assert!(out.contains("0 known"), "{out}");

    let ctx = Context {
        pane: Some("7".into()),
        ws: None,
        config_dir: Some("/cfg/lyrel".into()),
    };
    let out = human(run_cli(&["lyrel", "doctor"], &ctx, &mut doctor_backend()));
    assert!(out.contains("set (/cfg/lyrel)"), "{out}");
}

/// Missing hooks are the reason a perfectly healthy-looking agent never
/// reports and `lyrel wait` sits there until it times out. `doctor` is the
/// verb people run when something is not working, so it is where that has
/// to be visible — and it long claimed to check hooks without doing so.
#[test]
fn doctor_reports_where_the_agent_status_hooks_stand() {
    use lyrel_protocol::core::agent_hooks::HookAgent;

    let mut backend = doctor_backend();
    // The real backend answers for every agent it knows how to install
    // hooks for, so the mock does too — the interesting part is that the
    // three states are told apart, not that a lookup can come back empty.
    backend.agent_hooks_states = HookAgent::ALL
        .into_iter()
        .map(|agent| match agent {
            HookAgent::OhMyPi => (agent, HooksState::Installed),
            HookAgent::Pi => (agent, HooksState::Outdated),
            other => (other, HooksState::NotInstalled),
        })
        .collect();
    let out = run_cli(&["lyrel", "doctor"], &Context::default(), &mut backend);
    let Outcome::Report(r) = out else {
        panic!("doctor reports");
    };
    assert!(r.human.contains("agent hooks"), "{}", r.human);
    assert!(
        r.human.contains("OUTDATED"),
        "an outdated hook is the quiet failure worth shouting about: {}",
        r.human
    );
    assert!(
        r.human.contains("Settings → Integrations"),
        "say where the fix is: {}",
        r.human
    );
    assert_eq!(r.json["hooks"]["installed"], serde_json::json!(["omp"]));
    assert_eq!(r.json["hooks"]["outdated"], serde_json::json!(["pi"]));
    assert_eq!(
        r.json["hooks"]["not_installed"]
            .as_array()
            .expect("the rest are reported as a list, not omitted")
            .len(),
        HookAgent::ALL.len() - 2
    );

    // A backend that cannot read hook state at all — a `-m` run, where the
    // hooks live on the other machine — says so rather than reporting a
    // machine-wide gap that is not there.
    let out = human(run_cli(
        &["lyrel", "doctor"],
        &Context::default(),
        &mut doctor_backend(),
    ));
    assert!(out.contains("unknown"), "{out}");
}

/// An unreachable server is *the* finding doctor exists for, so the verb
/// exits non-zero over it — `lyrel doctor || alert` has to fire — while
/// still printing the full report (#592).
#[test]
fn doctor_exits_nonzero_when_the_server_is_unreachable() {
    let mut backend = mock();
    backend.unreachable = true;
    let out = run_cli(&["lyrel", "doctor"], &Context::default(), &mut backend);
    let Outcome::Exit(1, r) = out else {
        panic!("an unreachable server is an exit 1, not a plain report: {out:?}");
    };
    assert_eq!(r.json["server"]["reachable"], serde_json::json!(false));
    // The rest of the report still goes out — the context rows are the
    // other half of what doctor is for.
    assert!(r.human.contains("LYREL_CONFIG_DIR"), "{}", r.human);
    assert!(r.human.contains("unreachable"), "{}", r.human);
    // No Status/Routes round-trips happen once hello has failed.
    assert!(
        backend.control_calls.is_empty(),
        "{:?}",
        backend.control_calls
    );
}

#[test]
fn doctor_with_machine_flag_separates_local_shell_env_from_remote_context() {
    let ctx = Context {
        pane: Some("7".into()),
        ws: Some("0d4e1a54-0000-4000-8000-000000000001".into()),
        config_dir: Some("/cfg/lyrel".into()),
    };
    let out = run_cli(
        &["lyrel", "-m", "devbox", "doctor"],
        &ctx,
        &mut doctor_backend(),
    );
    let Outcome::Report(r) = out else {
        panic!("doctor reports");
    };
    assert!(
        r.human.contains("ignored for -m devbox"),
        "human table should mark local LYREL_WS/LYREL_PANE as ignored for -m: {}",
        r.human
    );
    assert!(
        r.human.contains("set (/cfg/lyrel)"),
        "LYREL_CONFIG_DIR still locates the local router: {}",
        r.human
    );
    assert_eq!(r.json["context"]["config_dir"], serde_json::json!(true));
    assert_eq!(r.json["context"]["workspace"], serde_json::json!(false));
    assert_eq!(r.json["context"]["pane"], serde_json::json!(false));
    assert_eq!(r.json["context"]["machine"], serde_json::json!("devbox"));
    assert_eq!(r.json["local_env"]["workspace"], serde_json::json!(true));
    assert_eq!(r.json["local_env"]["pane"], serde_json::json!(true));
}

#[test]
fn doctor_with_machine_flag_reports_remote_hook_state_instead_of_local_only_message() {
    use lyrel_protocol::core::agent_hooks::HookAgent;

    let mut backend = doctor_backend();
    backend.agent_hooks_states = HookAgent::ALL
        .into_iter()
        .map(|agent| match agent {
            HookAgent::Pi => (agent, HooksState::Installed),
            HookAgent::OhMyPi => (agent, HooksState::Outdated),
            other => (other, HooksState::NotInstalled),
        })
        .collect();
    let Outcome::Report(r) = run_cli(
        &["lyrel", "-m", "devbox", "doctor"],
        &Context::default(),
        &mut backend,
    ) else {
        panic!("doctor reports");
    };
    assert!(
        !r.human.contains("hooks are a local install"),
        "remote doctor must not claim hooks are a local install: {}",
        r.human
    );
    assert!(r.human.contains("Pi up to date"), "{}", r.human);
    assert!(r.human.contains("OMP OUTDATED"), "{}", r.human);
    assert_eq!(r.json["hooks"]["installed"], serde_json::json!(["pi"]));
    assert_eq!(r.json["hooks"]["outdated"], serde_json::json!(["omp"]));
}

#[test]
fn doctor_reports_capabilities_incompatibilities_missing_reasons_and_restart_entry() {
    use lyrel_protocol::daemon::control::{ControlHelloOk, RouteInfo, ServerStatus, feature};

    let mut backend = mock();
    backend.hello_override = Some(ControlHelloOk {
        control_version: CONTROL_VERSION - 1,
        protocol_version: PROTOCOL_VERSION,
        build: "25.1.0".into(),
        separator: '/',
        home: "/home/dev".into(),
        os: Some("linux".into()),
        agent_environment: None,
        features: vec![feature::CONTROL.into(), feature::MACHINE_TREE.into()],
        instance: "old-inst".into(),
        started_at: None,
    });
    backend.replies.push_back(ReplyOk::Status(ServerStatus {
        pid: 9001,
        uptime_secs: 3725,
        panes: 4,
        control_version: CONTROL_VERSION - 1,
        protocol_version: PROTOCOL_VERSION,
        build: "25.1.0".into(),
        socket: "/tmp/control.sock".into(),
    }));
    backend.replies.push_back(ReplyOk::Routes(vec![RouteInfo {
        key: "dev@prod-box:22".into(),
        kind: "ssh".into(),
        connected: true,
    }]));

    let Outcome::Report(r) = run_cli(&["lyrel", "doctor"], &Context::default(), &mut backend)
    else {
        panic!("doctor reports");
    };
    assert!(r.human.contains("cli build"), "{}", r.human);
    assert!(r.human.contains("1h 2m"), "{}", r.human);
    assert!(r.human.contains("capabilities"), "{}", r.human);
    assert!(r.human.contains("incompatibilities"), "{}", r.human);
    assert!(r.human.contains("missing capabilities"), "{}", r.human);
    assert!(r.human.contains("dev@prod-box:22"), "{}", r.human);
    assert!(r.human.contains("lyrel server restart"), "{}", r.human);

    assert_eq!(
        r.json["cli_build"],
        serde_json::json!(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(r.json["server"]["build"], serde_json::json!("25.1.0"));
    assert_eq!(r.json["server"]["uptime_secs"], serde_json::json!(3725));
    assert_eq!(
        r.json["server"]["restart_command"],
        serde_json::json!("lyrel server restart")
    );
    assert!(
        !r.json["server"]["incompatibilities"]
            .as_array()
            .expect("incompatibilities array")
            .is_empty()
    );
    assert!(
        !r.json["server"]["missing_capabilities"]
            .as_array()
            .expect("missing_capabilities array")
            .is_empty()
    );
}
