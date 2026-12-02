use crate::address::Context;
use crate::commands::execute;
use crate::commands::test_support::cli;
use crate::commands::test_support::human;
use crate::commands::test_support::mock;
use crate::commands::test_support::run_cli;
use lyrel_protocol::daemon::control::CONTROL_VERSION;
use lyrel_protocol::daemon::control::ControlRequest;
use lyrel_protocol::daemon::control::ReplyOk;
use lyrel_protocol::daemon::protocol::PROTOCOL_VERSION;

#[test]
fn a_machine_flag_refuses_the_local_server_verbs() {
    for verb in ["start", "stop"] {
        let mut backend = mock();
        let err = execute(
            cli(&["lyrel", "-m", "devbox", "server", verb]),
            &Context::default(),
            &mut backend,
        )
        .expect_err("server start/stop verbs are local-only");
        let msg = err.to_string();
        assert!(msg.contains("LOCAL"), "{msg}");
        assert!(msg.contains(verb), "{msg}");
        assert!(
            backend.control_calls.is_empty(),
            "the refusal must come before any dial"
        );
    }
}

#[test]
fn remote_server_restart_dispatches_through_router_and_surfaces_errors() {
    let mut backend = mock();
    let out = run_cli(
        &["lyrel", "-m", "devbox", "server", "restart"],
        &Context::default(),
        &mut backend,
    );
    assert_eq!(backend.remote_restarts, 1);
    let rendered = human(out);
    assert!(rendered.contains("devbox"), "{rendered}");
    assert!(rendered.contains("restarted"), "{rendered}");

    let mut failing = mock();
    failing.remote_restart_error = Some("route link down".into());
    let err = execute(
        cli(&["lyrel", "-m", "devbox", "server", "restart"]),
        &Context::default(),
        &mut failing,
    )
    .expect_err("router restart failure must surface clearly");
    assert_eq!(failing.remote_restarts, 1);
    assert!(err.to_string().contains("route link down"), "{err}");
}

#[test]
fn remote_server_logs_reads_and_tails_remote_log_file() {
    use lyrel_protocol::daemon::control::ServerStatus;

    let mut backend = mock();
    backend.hello_separator = '/';
    backend.hello_home = "/home/me".into();
    backend.replies.push_back(ReplyOk::Status(ServerStatus {
        pid: 4242,
        uptime_secs: 61,
        panes: 3,
        control_version: CONTROL_VERSION,
        protocol_version: PROTOCOL_VERSION,
        build: "26.7.5".into(),
        socket: "/tmp/lyrel-abc/control.sock".into(),
    }));
    let log_text: String = (1..=50).map(|i| format!("line-{i}\n")).collect();
    backend.files.insert(
        "/home/me/.config/lyrel/lyrel.log".into(),
        log_text.into_bytes(),
    );

    let out = run_cli(
        &["lyrel", "-m", "devbox", "server", "logs"],
        &Context::default(),
        &mut backend,
    );
    let crate::commands::Outcome::Report(report) = out else {
        panic!("server logs returns a report");
    };
    assert!(
        report.human.contains("/home/me/.config/lyrel/lyrel.log"),
        "{}",
        report.human
    );
    assert!(report.human.contains("line-50"), "{}", report.human);
    assert!(!report.human.contains("line-1\n"), "{}", report.human);
    assert_eq!(report.json["lines"].as_array().unwrap().len(), 40);
    assert_eq!(
        report.json["path"],
        serde_json::json!("/home/me/.config/lyrel/lyrel.log")
    );
    assert_eq!(report.json["machine"], serde_json::json!("devbox"));
    assert_eq!(
        backend
            .read_file_calls
            .iter()
            .map(|(p, _)| p.as_str())
            .collect::<Vec<_>>(),
        vec![
            "/tmp/lyrel-abc/lyrel.log",
            "/home/me/.config/lyrel/lyrel.log",
        ]
    );
}

#[test]
fn remote_server_logs_reports_missing_log_or_surfaces_read_errors() {
    use lyrel_protocol::daemon::control::ServerStatus;

    let mut backend = mock();
    backend.hello_separator = '/';
    backend.hello_home = "/home/me".into();
    backend.replies.push_back(ReplyOk::Status(ServerStatus {
        pid: 4242,
        uptime_secs: 61,
        panes: 0,
        control_version: CONTROL_VERSION,
        protocol_version: PROTOCOL_VERSION,
        build: "26.7.5".into(),
        socket: "/home/me/.config/lyrel/control.sock".into(),
    }));
    let out = run_cli(
        &["lyrel", "-m", "devbox", "server", "logs"],
        &Context::default(),
        &mut backend,
    );
    let rendered = human(out);
    assert!(rendered.contains("no log file yet"), "{rendered}");

    let mut failing = mock();
    failing.hello_separator = '/';
    failing.hello_home = "/home/me".into();
    failing.replies.push_back(ReplyOk::Status(ServerStatus {
        pid: 4242,
        uptime_secs: 61,
        panes: 0,
        control_version: CONTROL_VERSION,
        protocol_version: PROTOCOL_VERSION,
        build: "26.7.5".into(),
        socket: "/home/me/.config/lyrel/control.sock".into(),
    }));
    failing.read_file_error = Some("permission denied".into());
    let err = execute(
        cli(&["lyrel", "-m", "devbox", "server", "logs"]),
        &Context::default(),
        &mut failing,
    )
    .expect_err("non-NotFound read errors must surface");
    assert!(err.to_string().contains("permission denied"), "{err}");
}

#[test]
fn status_and_machine_ls_are_single_aggregate_requests() {
    use lyrel_protocol::daemon::control::{RouteInfo, ServerStatus};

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
    let out = run_cli(&["lyrel", "status"], &Context::default(), &mut backend);
    assert_eq!(backend.control_calls, vec![ControlRequest::Status]);
    let rendered = human(out);
    assert!(rendered.contains("4242"), "{rendered}");
    assert!(rendered.contains("61s"), "{rendered}");

    let mut backend = mock();
    backend.replies.push_back(ReplyOk::Routes(vec![RouteInfo {
        key: "me@build-box:22".into(),
        kind: "ssh".into(),
        connected: true,
    }]));
    let out = run_cli(
        &["lyrel", "machine", "ls"],
        &Context::default(),
        &mut backend,
    );
    assert_eq!(backend.control_calls, vec![ControlRequest::Routes]);
    let rendered = human(out);
    assert!(
        rendered.contains("local"),
        "machine 0 is always listed: {rendered}"
    );
    assert!(rendered.contains("me@build-box:22"), "{rendered}");
}

#[test]
fn machine_connect_and_disconnect_route_through_control_and_emit_json() {
    use crate::commands::test_support::json_of;
    use lyrel_protocol::daemon::control::RouteInfo;

    let mut backend = mock();
    backend.replies.push_back(ReplyOk::Route(RouteInfo {
        key: "me@build-box:22".into(),
        kind: "ssh".into(),
        connected: true,
    }));
    let out = run_cli(
        &["lyrel", "machine", "connect", "build-box", "--json"],
        &Context::default(),
        &mut backend,
    );
    assert_eq!(
        backend.control_calls,
        vec![ControlRequest::MachineConnect {
            profile: "build-box".into(),
        }]
    );
    let json = json_of(out);
    assert_eq!(json["key"], "me@build-box:22");
    assert_eq!(json["kind"], "ssh");
    assert_eq!(json["connected"], true);

    let mut backend = mock();
    backend.replies.push_back(ReplyOk::Route(RouteInfo {
        key: "me@build-box:22".into(),
        kind: "ssh".into(),
        connected: false,
    }));
    let out = run_cli(
        &["lyrel", "machine", "disconnect", "build-box", "--json"],
        &Context::default(),
        &mut backend,
    );
    assert_eq!(
        backend.control_calls,
        vec![ControlRequest::MachineDisconnect {
            machine: "build-box".into(),
        }]
    );
    let json = json_of(out);
    assert_eq!(json["key"], "me@build-box:22");
    assert_eq!(json["connected"], false);
}
