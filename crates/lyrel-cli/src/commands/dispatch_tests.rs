use crate::address::Context;
use crate::commands::execute;
use crate::commands::test_support::cli;
use crate::commands::test_support::mock;

#[test]
fn lifecycle_verbs_refuse_without_wire_traffic_when_peer_lacks_capability() {
    for (args, needle) in [
        (vec!["lyrel", "ws", "stop", "api"], "workspace-stop-v1"),
        (
            vec!["lyrel", "machine", "connect", "devbox"],
            "machine-link-v1",
        ),
        (
            vec!["lyrel", "machine", "disconnect", "devbox"],
            "machine-link-v1",
        ),
    ] {
        let mut backend = mock();
        backend.workspace_stop_supported = false;
        backend.machine_link_supported = false;
        let err = execute(cli(&args), &Context::default(), &mut backend)
            .expect_err("verbs must refuse cleanly when peer lacks the capability");
        assert!(
            err.to_string().contains(needle),
            "{args:?} should mention '{needle}': {err}"
        );
        assert!(
            backend.control_calls.is_empty(),
            "{args:?} must not send unsupported requests to older peers"
        );
    }
}

#[test]
fn machine_flag_ignores_local_pane_and_workspace_env_defaults() {
    let api_id = mock().machine.workspaces[0].id.to_string();
    let local_ctx = Context {
        pane: Some("3".into()),
        ws: Some(api_id),
        config_dir: Some("/cfg/lyrel".into()),
    };

    for args in [
        vec!["lyrel", "-m", "devbox", "send", "echo hi"],
        vec!["lyrel", "-m", "devbox", "capture"],
        vec!["lyrel", "-m", "devbox", "exec", "--", "echo", "hi"],
        vec!["lyrel", "-m", "devbox", "split", "--horizontal"],
        vec!["lyrel", "-m", "devbox", "tab", "ls"],
        vec!["lyrel", "-m", "devbox", "ws", "tree"],
    ] {
        let mut backend = mock();
        let err = execute(cli(&args), &local_ctx, &mut backend)
            .expect_err("with -m, omitted targets must not fall back to local LYREL_PANE/LYREL_WS");
        assert!(
            err.to_string().contains("explicit"),
            "{args:?} should ask for an explicit target: {err}"
        );
        assert!(
            backend.sent.is_empty(),
            "{args:?} must not send to local pane"
        );
        assert!(
            backend.captured.is_empty(),
            "{args:?} must not capture local pane"
        );
        assert!(
            backend.execs.is_empty(),
            "{args:?} must not exec in local pane"
        );
        assert!(
            backend.spawned.is_empty(),
            "{args:?} must not split local pane"
        );
    }
}

#[test]
fn machine_flag_exec_does_not_misclassify_colliding_remote_pane_id_as_own_shell() {
    let local_ctx = Context {
        pane: Some("3".into()),
        ws: Some(mock().machine.workspaces[0].id.to_string()),
        config_dir: Some("/cfg/lyrel".into()),
    };
    let mut backend = mock();
    backend.exec_run.end = crate::exec::ExecEnd::Busy;
    let err = execute(
        cli(&["lyrel", "-m", "devbox", "exec", "%3", "--", "echo", "hi"]),
        &local_ctx,
        &mut backend,
    )
    .expect_err("busy remote pane still reports busy");
    let msg = err.to_string();
    assert!(
        !msg.contains("is this shell"),
        "a remote pane whose numeric id matches local LYREL_PANE must not be treated as this shell: {msg}"
    );
    assert!(msg.contains("not at a shell prompt"), "{msg}");
}
