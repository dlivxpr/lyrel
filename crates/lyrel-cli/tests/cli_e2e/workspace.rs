use super::*;

pub(super) fn ls_on_an_empty_server(daemon: &Daemon) {
    let out = daemon.run_ok(&["ls"]);
    assert!(out.contains("no workspaces"), "{out}");
}

pub(super) fn new_builds_a_workspace_with_a_live_pane(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let ws_id = created["id"].as_str().expect("new prints the workspace id");
    let pane = created["pane"].as_u64().expect("new prints the pane id");
    assert!(pane >= 1, "the daemon names panes from 1, got {pane}");

    let listed = daemon.run_json(&["ls"]);
    let workspaces = listed["workspaces"]
        .as_array()
        .expect("ls --json lists workspaces");
    assert_eq!(workspaces.len(), 1, "{listed}");
    assert_eq!(workspaces[0]["id"].as_str(), Some(ws_id), "{listed}");
    assert_eq!(workspaces[0]["panes"].as_u64(), Some(1), "{listed}");

    let panes = daemon.run_ok(&["pane", "ls"]);
    assert!(panes.contains(&format!("%{pane}")), "{panes}");
}

/// A pane's owner is the workspace allowed to attach to it, and the GUI
/// respawns over anything else — so every way the CLI makes a pane has to
/// stamp that id, not a name of its own. It used to write a literal
/// "lyrel-cli", which left a CLI-built workspace rebuilt from scratch the
/// first time a window opened on it: fresh shells, the live ones orphaned.
pub(super) fn every_pane_the_cli_files_names_its_workspace_as_owner(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let ws_id = created["id"]
        .as_str()
        .expect("new prints the workspace id")
        .to_string();

    let tab = daemon.run_json(&["tab", "new", &ws_id, "--cwd", &workdir()]);
    let tabbed = tab["pane"].as_u64().expect("tab new prints the pane id");
    daemon.run_json(&["split", &format!("%{tabbed}"), "--horizontal"]);

    let listed = daemon.run_json(&["pane", "ls", "--all"]);
    let panes = listed["panes"]
        .as_array()
        .expect("pane ls --all prints the daemon registry");
    let ours: Vec<&serde_json::Value> = panes
        .iter()
        .filter(|p| p["workspace"].as_str() == Some(ws_id.as_str()))
        .collect();
    // `run --keep` files a pane the same way, but its command has to exit for
    // the CLI to return, and the registry drops the pane with it — so the
    // three that outlive their command are what can be read back here.
    assert_eq!(
        ours.len(),
        3,
        "new, tab new and split each filed one pane: {listed}"
    );
    for pane in ours {
        assert_eq!(
            pane["owner"].as_str(),
            Some(ws_id.as_str()),
            "a pane its workspace holds must name that workspace as owner: {pane}"
        );
    }
}

pub(super) fn ws_stop_ends_shells_and_keeps_layout_with_json_and_idempotency(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let ws_id = created["id"]
        .as_str()
        .expect("new prints workspace id")
        .to_string();
    let first_pane = created["pane"].as_u64().expect("new prints pane id");
    assert_eq!(
        created["pane_id"].as_str(),
        Some(format!("%{first_pane}").as_str())
    );
    let split = daemon.run_json(&["split", &format!("%{first_pane}"), "--horizontal"]);
    let second_pane = split["pane"].as_u64().expect("split prints pane id");
    assert_eq!(
        split["pane_id"].as_str(),
        Some(format!("%{second_pane}").as_str())
    );
    assert_eq!(split["focus"], false);

    let stopped = daemon.run_json(&["ws", "stop", &ws_id]);
    assert_eq!(stopped["stopped"].as_str(), Some(ws_id.as_str()));
    let stopped_panes: Vec<u64> = stopped["panes"]
        .as_array()
        .expect("ws stop --json lists stopped panes")
        .iter()
        .filter_map(|v| v.as_u64())
        .collect();
    assert!(stopped_panes.contains(&first_pane), "{stopped}");
    assert!(stopped_panes.contains(&second_pane), "{stopped}");

    // Layout is preserved while the shells are stopped (asleep).
    let listed = daemon.run_json(&["ls"]);
    let ws = listed["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"].as_str() == Some(ws_id.as_str()))
        .expect("workspace layout must survive ws stop");
    assert_eq!(ws["tabs"].as_u64(), Some(1));
    assert_eq!(ws["panes"].as_u64(), Some(2));

    let panes = daemon.run_json(&["pane", "ls", &ws_id]);
    for pane in panes["panes"].as_array().unwrap() {
        assert_eq!(
            pane["hibernated"], true,
            "stopped panes must be asleep: {pane}"
        );
    }

    // Idempotent second stop succeeds with 0 newly stopped panes.
    let again = daemon.run_json(&["ws", "stop", &ws_id]);
    assert_eq!(again["stopped"].as_str(), Some(ws_id.as_str()));
    assert_eq!(again["panes"].as_array().unwrap().len(), 0, "{again}");
}

pub(super) fn machine_connect_and_disconnect_report_consistent_errors_for_unknown_targets(
    daemon: &Daemon,
) {
    let connect = daemon.run(&["machine", "connect", "no-such-profile", "--json"]);
    assert_eq!(connect.status.code(), Some(1));
    assert!(
        connect.stdout.is_empty(),
        "failed command must not emit partial JSON on stdout: {}",
        String::from_utf8_lossy(&connect.stdout)
    );
    let stderr = String::from_utf8_lossy(&connect.stderr);
    assert!(
        stderr.contains("no SSH profile"),
        "expected missing profile diagnostic, got: {stderr}"
    );

    let disconnect = daemon.run(&["machine", "disconnect", "no-such-machine", "--json"]);
    assert_eq!(disconnect.status.code(), Some(1));
    assert!(disconnect.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&disconnect.stderr);
    assert!(
        stderr.contains("no machine"),
        "expected missing machine diagnostic, got: {stderr}"
    );
}
