#![cfg(unix)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_core::client::{ControlClient, ControlHello, ControlRequest, ReplyOk};
use lyrel_core::core::machine::Axis;
use lyrel_core::core::machine::workbench::{
    WorkbenchBlock, WorkbenchLayoutChange, WorkbenchLayoutOp, WorkbenchLayoutSnapshot,
    WorkbenchReceipt, WorkbenchResult,
};
use lyrel_core::core::session::WorkspaceId;
use lyrel_core::daemon::control::{ControlClientMsg, ControlServerMsg};
use lyrel_core::daemon::transport::{self, Stream};
use lyrel_core::lyrel_protocol::daemon::control_endpoint;
use uuid::Uuid;

struct Daemon(Child);

impl Daemon {
    fn start(package: &Path, config: &Path) -> Self {
        std::fs::create_dir_all(config).unwrap();
        Self(
            Command::new(package.join("lyrel-server"))
                .args(["--daemon", "--config-dir"])
                .arg(config)
                .env_clear()
                .env("HOME", config)
                .env("XDG_DATA_HOME", config.join("data"))
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn await_control(path: &Path, name: &str, stable_id: &str) -> ControlClient {
    let deadline = Instant::now() + Duration::from_secs(8);
    let hello = ControlHello::host_rpc(name, name).with_workbench_client(stable_id);
    loop {
        match ControlClient::connect_at(path, &hello) {
            Ok(client) => return client,
            Err(error) => assert!(Instant::now() < deadline, "{error}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn change(workspace: WorkspaceId, revision: u64, operation: WorkbenchLayoutOp) -> ControlRequest {
    ControlRequest::workbench_change(
        workspace,
        WorkbenchLayoutChange {
            op_id: Uuid::new_v4(),
            expected_layout_rev: revision,
            operation,
            mandatory: vec![],
        },
    )
}

fn reply<T: serde::de::DeserializeOwned>(client: &ControlClient, request: ControlRequest) -> T {
    let ReplyOk::Path(json) = client.request(request).unwrap() else {
        panic!("expected a workbench reply");
    };
    serde_json::from_str(&json).unwrap()
}

fn send_without_reading_ack(path: &Path, request: ControlRequest) -> Stream {
    let mut origin = transport::connect_endpoint_at(path).unwrap();
    origin
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    ControlClientMsg::Hello(
        ControlHello::host_rpc("lost-ack", "lost-ack").with_workbench_client("fixture-writer"),
    )
    .encode(&mut origin)
    .unwrap();
    assert!(matches!(
        ControlServerMsg::read(&mut origin).unwrap(),
        ControlServerMsg::HelloOk(_)
    ));
    ControlClientMsg::Request {
        req_id: 1,
        req: request,
    }
    .encode(&mut origin)
    .unwrap();
    origin.flush().unwrap();
    origin
}

fn package(stage: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(stage).unwrap_or_else(|| panic!("missing {stage}")))
}

fn qualify(newer: &Path, older: &Path, format: u64, label: &str) {
    let sandbox = tempfile::tempdir().unwrap();
    let config = sandbox.path().join("config");
    let path = control_endpoint::socket_path_in(&config, &[std::env::temp_dir()]).unwrap();
    let preceding = Daemon::start(older, &config);
    let creator = await_control(&path, "creator", "creator");
    let ReplyOk::WorkspaceTree(tree) = creator
        .request(ControlRequest::WorkspaceCreate {
            name: Some("Rollback fixture".into()),
            workspace: None,
        })
        .unwrap()
    else {
        panic!("expected workspace");
    };
    let workspace = tree.id;
    drop((creator, preceding));
    let daemon = Daemon::start(newer, &config);
    let observer = await_control(&path, "observer", "observer");
    let id = Uuid::new_v4();
    let unrelated = Uuid::new_v4();
    let future = WorkbenchBlock::new(
        "novel://application-v9".into(),
        "{ \"encoded\" : [ 9, 0, 7 ], \"literal\": \"\\u0061\" }\n".into(),
    );
    let operation = change(
        workspace,
        0,
        WorkbenchLayoutOp::Split {
            anchor: None,
            id,
            block: future.clone(),
            axis: Axis::Horizontal,
            first: false,
        },
    );
    let snapshot = |reader: &ControlClient| -> WorkbenchLayoutSnapshot {
        reply(reader, ControlRequest::workbench_layout(workspace))
    };
    assert_eq!(snapshot(&observer).layout.revision, 0);
    let origin = send_without_reading_ack(&path, operation.clone());
    let deadline = Instant::now() + Duration::from_secs(8);
    let receipt_limit = loop {
        let seen = snapshot(&observer);
        if seen.layout.revision == 1 {
            assert_eq!(seen.layout.root.unwrap().pane_ids(), [id]);
            assert_eq!(seen.layout.blocks.get(&id), Some(&future));
            break seen.receipt_limit;
        }
        assert!(
            Instant::now() < deadline,
            "observer never saw committed change"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(origin);
    let file = config.join(format!("workbench-{workspace}.json"));
    let actual_bytes = std::fs::read(&file).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&actual_bytes).unwrap();
    assert_eq!(saved["format"], format);
    if format == 2 {
        assert_eq!(saved["workspace"], workspace.to_string());
    } else {
        assert!(saved.get("workspace").is_none());
    }
    if let Some(dir) = std::env::var_os("LYREL_ROLLBACK_EVIDENCE") {
        std::fs::write(
            PathBuf::from(dir).join(format!("{label}-workspace.json")),
            actual_bytes,
        )
        .unwrap();
    }
    drop((observer, daemon));

    let daemon = Daemon::start(older, &config);
    let returning = await_control(&path, "returning", "fixture-writer");
    assert_eq!(
        reply::<WorkbenchReceipt>(&returning, operation.clone()),
        WorkbenchReceipt {
            result: WorkbenchResult::Applied,
            revision: 1
        }
    );
    let seen = snapshot(&returning);
    assert_eq!(seen.layout.revision, 1);
    assert_eq!(seen.layout.root.unwrap().pane_ids(), [id]);
    let unrelated_operation = WorkbenchLayoutOp::Split {
        anchor: Some(id),
        id: unrelated,
        block: WorkbenchBlock::new("document".into(), "{}".into()),
        axis: Axis::Vertical,
        first: false,
    };
    let unsupported_name = "required-unavailable-write-semantics";
    let unsupported = ControlRequest::workbench_change(
        workspace,
        WorkbenchLayoutChange {
            op_id: Uuid::new_v4(),
            expected_layout_rev: 1,
            operation: unrelated_operation.clone(),
            mandatory: vec![unsupported_name.into()],
        },
    );
    let error = returning.request(unsupported).unwrap_err().to_string();
    assert!(
        error.contains("unsupported mandatory workbench write constraint"),
        "{error}"
    );
    assert!(error.contains(unsupported_name), "{error}");
    assert_eq!(snapshot(&returning).layout.revision, 1);
    assert_eq!(
        reply::<WorkbenchReceipt>(&returning, change(workspace, 1, unrelated_operation)),
        WorkbenchReceipt {
            result: WorkbenchResult::Applied,
            revision: 2
        }
    );
    let rewritten: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(rewritten["format"], 1);
    // Distinct stale submissions age the original receipt out without changing the layout.
    for _ in 1..receipt_limit {
        let stale = change(workspace, 1, WorkbenchLayoutOp::Close { id: unrelated });
        assert_eq!(
            reply::<WorkbenchReceipt>(&returning, stale).result,
            WorkbenchResult::Stale
        );
    }
    assert_eq!(
        reply::<WorkbenchReceipt>(&returning, operation),
        WorkbenchReceipt {
            result: WorkbenchResult::Unknown,
            revision: 2
        }
    );
    drop((returning, daemon));

    let _daemon = Daemon::start(newer, &config);
    let reader = await_control(&path, "reverse-roundtrip", "reader");
    let roundtrip = snapshot(&reader).layout;
    assert_eq!(roundtrip.revision, 2);
    assert_eq!(roundtrip.root.unwrap().pane_ids(), [id, unrelated]);
    let retained = &roundtrip.blocks[&id];
    assert_eq!(retained.kind(), future.kind());
    assert_eq!(
        retained.raw_payload().as_bytes(),
        future.raw_payload().as_bytes()
    );
    println!(
        "{label}: workspace format {format}, recovered revision 1 once; eviction Unknown; opaque kind and payload preserved"
    );
}

#[test]
#[ignore = "requires three independently built Next candidate packages"]
fn adjacent_workspace_rollbacks_preserve_receipts_and_opaque_blocks() {
    let n = package("LYREL_ROLLBACK_N");
    let n1 = package("LYREL_ROLLBACK_N1");
    let n2 = package("LYREL_ROLLBACK_N2");
    qualify(&n1, &n, 1, "N+1-to-N");
    qualify(&n2, &n1, 2, "N+2-to-N+1");
}
