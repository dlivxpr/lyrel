//! Black-box WebSocket + HTTP + startup 2PC fail-closed integration tests for Ticket 03.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::workspace_labels::{
    CODE_WORKSPACE_LABEL_STORAGE_UNCERTAIN, labels_transaction_path,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::binary::file_transfer::{
    FileBeginMetadata, FileEncoding, FileTransferFrame, encode_file_transfer_frame,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

async fn start_server(
    home: &TempDir,
    bearer_token: Option<String>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_ticket03_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let state = Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .expect("SharedDaemonState::initialize should succeed"),
    );
    let config = HttpServerConfig {
        server_id: "srv_ticket03_test".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), config)
        .await
        .expect("bind server");
    (server, state)
}

async fn connect_and_admit(
    addr: SocketAddr,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "test-client-03",
        "clientType": "browser",
        "capabilities": {
            "ownedSubscriptions": true,
            "evolvableHelloRejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    // Expect server_info status frame.
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("timeout waiting server_info")
        .expect("stream closed")
        .expect("ws frame");
    let txt = frame.into_text().unwrap();
    assert!(
        txt.contains("server_info"),
        "expected server_info, got {txt}"
    );
    ws
}

async fn recv_session_response(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    expected_request_id: Option<&str>,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timeout waiting rpc response")
            .expect("stream closed")
            .expect("ws frame");
        let txt = match frame {
            Message::Text(t) => t,
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected ws frame while waiting for rpc response: {other:?}"),
        };
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v["type"] != "session" {
            continue;
        }
        let inner = &v["message"];
        let msg_type = inner["type"].as_str().unwrap_or("");
        if let Some(req_id) = expected_request_id {
            let actual_req_id = inner["payload"]["requestId"]
                .as_str()
                .or_else(|| inner["requestId"].as_str());
            if actual_req_id == Some(req_id) {
                return inner.clone();
            }
            continue;
        }
        if matches!(
            msg_type,
            "checkout_status_update"
                | "workspace_update"
                | "lyrel.fs.directory.update"
                | "agent_attention_required"
                | "terminal_attention_required"
        ) {
            continue;
        }
        return inner.clone();
    }
}

async fn send_rpc(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    msg: Value,
) -> Value {
    let expected_req_id = msg
        .get("requestId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let envelope = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    recv_session_response(ws, expected_req_id.as_deref()).await
}

async fn raw_http_get(addr: SocketAddr, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let resp = String::from_utf8_lossy(&buf).into_owned();
    let status = resp
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    let body = resp
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}

#[tokio::test]
async fn ws_projects_workspaces_sync_labels_suggestions_and_binary_file_transfer_e2e() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    fs::write(project_dir.path().join("README.md"), "hello repo").unwrap();
    fs::create_dir_all(project_dir.path().join(".github/workflows")).unwrap();
    fs::write(
        project_dir.path().join(".github/workflows/ci.yml"),
        "name: ci",
    )
    .unwrap();
    fs::create_dir_all(project_dir.path().join("node_modules/pkg")).unwrap();
    fs::write(project_dir.path().join("node_modules/pkg/index.js"), "skip").unwrap();
    fs::write(home.path().join("client-keypair.json"), "top-secret").unwrap();

    let (server, _state) = start_server(&home, None).await;
    let addr = server.local_addr();
    let mut ws = connect_and_admit(addr).await;

    // 1. Add project -> returns prj_<16 hex>.
    let add_res = send_rpc(
        &mut ws,
        json!({
            "type": "project.add.request",
            "requestId": "p1",
            "cwd": project_dir.path().to_string_lossy(),
        }),
    )
    .await;
    assert_eq!(add_res["type"], "project.add.response");
    let project_id = add_res["payload"]["project"]["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(project_id.starts_with("prj_") && project_id.len() == 20);

    // 2. List projects with Directory Sync cursor.
    let list_p = send_rpc(
        &mut ws,
        json!({ "type": "project.list.request", "requestId": "p2" }),
    )
    .await;
    assert_eq!(list_p["type"], "project.list.response");
    let p_gen = list_p["payload"]["sync"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let p_seq = list_p["payload"]["sync"]["headSeq"].as_u64().unwrap();
    assert_eq!(list_p["payload"]["projects"].as_array().unwrap().len(), 1);

    let list_p_delta = send_rpc(
        &mut ws,
        json!({
            "type": "project.list.request",
            "requestId": "p3",
            "sync": { "generation": p_gen, "afterSeq": p_seq },
        }),
    )
    .await;
    assert_eq!(list_p_delta["payload"]["sync"]["mode"], "changes");
    assert!(
        list_p_delta["payload"]["projects"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 3. Create pure-directory workspace with idempotency key.
    let create_ws = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "w1",
            "idempotencyKey": "idem-ws-e2e",
            "title": "Main",
            "source": {
                "kind": "directory",
                "cwd": project_dir.path().to_string_lossy(),
                "projectId": project_id,
            }
        }),
    )
    .await;
    assert_eq!(create_ws["type"], "workspace.create.response");
    let ws_id = create_ws["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(create_ws["payload"]["workspace"]["kind"], "directory");

    // Replaying exact same creation request returns the exact same workspaceId.
    let replay_ws = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "w2",
            "idempotencyKey": "idem-ws-e2e",
            "title": "Main",
            "source": {
                "kind": "directory",
                "cwd": project_dir.path().to_string_lossy(),
                "projectId": project_id,
            }
        }),
    )
    .await;
    assert_eq!(replay_ws["payload"]["workspace"]["workspaceId"], ws_id);

    // 4. Visibility suffix isolation on fetch_workspaces_request.
    let ws_excl = send_rpc(
        &mut ws,
        json!({
            "type": "fetch_workspaces_request",
            "requestId": "w3",
            "includeBackground": false,
            "filter": {},
            "sort": {},
            "page": {},
            "subscribe": false,
        }),
    )
    .await;
    let excl_gen = ws_excl["payload"]["sync"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(excl_gen, p_gen);

    let ws_incl = send_rpc(
        &mut ws,
        json!({
            "type": "fetch_workspaces_request",
            "requestId": "w4",
            "includeBackground": true,
            "filter": {},
            "sort": {},
            "page": {},
            "subscribe": false,
        }),
    )
    .await;
    let incl_gen = ws_incl["payload"]["sync"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(incl_gen, format!("{p_gen}:background"));

    // 5. Assign & list workspace labels with independent generation.
    let assign_lbl = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.label.assignment.set.request",
            "requestId": "l1",
            "workspaceId": ws_id,
            "label": "Focus",
            "assigned": true,
        }),
    )
    .await;
    assert_eq!(
        assign_lbl["type"],
        "workspace.label.assignment.set.response"
    );

    let list_lbl = send_rpc(
        &mut ws,
        json!({ "type": "workspace.label.list.request", "requestId": "l2" }),
    )
    .await;
    let lbl_gen = list_lbl["payload"]["sync"]["generation"].as_str().unwrap();
    assert_ne!(
        lbl_gen, p_gen,
        "label sequence generation must be independent"
    );
    assert_eq!(list_lbl["payload"]["labels"].as_array().unwrap().len(), 1);

    // 6. Directory suggestions: keeps .github whitelist, drops node_modules.
    let sugg = send_rpc(
        &mut ws,
        json!({
            "type": "directory_suggestions_request",
            "requestId": "d1",
            "cwd": project_dir.path().to_string_lossy(),
            "query": "",
        }),
    )
    .await;
    assert_eq!(sugg["type"], "directory_suggestions_response");
    let entries = sugg["payload"]["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == ".github/workflows/ci.yml")
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["path"].as_str().unwrap().contains("node_modules"))
    );

    // 7. Binary file-transfer upload (0x10 -> 0x11 -> 0x12) + token HTTP download (bypasses Bearer).
    let begin = encode_file_transfer_frame(&FileTransferFrame::Begin {
        request_id: "up-1".to_owned(),
        metadata: FileBeginMetadata {
            mime: "text/plain".to_owned(),
            size: 12,
            encoding: FileEncoding::Utf8,
            modified_at: "2026-12-26T00:00:00.000Z".to_owned(),
            revision: None,
            file_name: Some("note.txt".to_owned()),
        },
    })
    .unwrap();
    let chunk = encode_file_transfer_frame(&FileTransferFrame::Chunk {
        request_id: "up-1".to_owned(),
        payload: Bytes::from_static(b"binary-hello"),
    })
    .unwrap();
    let end = encode_file_transfer_frame(&FileTransferFrame::End {
        request_id: "up-1".to_owned(),
    })
    .unwrap();

    ws.send(Message::Binary(begin)).await.unwrap();
    ws.send(Message::Binary(chunk)).await.unwrap();
    ws.send(Message::Binary(end)).await.unwrap();

    let up_msg_inner = recv_session_response(&mut ws, Some("up-1")).await;
    assert_eq!(up_msg_inner["type"], "file.upload.response");
    let stored_path = up_msg_inner["payload"]["storedPath"]
        .as_str()
        .unwrap()
        .to_owned();

    // Request download token for uploaded file -> HTTP GET /api/files/download returns bytes.
    let tok_res = send_rpc(
        &mut ws,
        json!({
            "type": "file_download_token_request",
            "requestId": "ft1",
            "cwd": home.path().to_string_lossy(),
            "path": stored_path,
        }),
    )
    .await;
    assert_eq!(tok_res["type"], "file_download_token_response");
    let token = tok_res["payload"]["token"].as_str().unwrap();
    let (status, body) = raw_http_get(addr, &format!("/api/files/download?token={token}")).await;
    assert_eq!(status, 200);
    assert_eq!(body, "binary-hello");

    // Request download token for client-keypair.json MUST be refused with path_forbidden.
    let denied = send_rpc(
        &mut ws,
        json!({
            "type": "file_download_token_request",
            "requestId": "ft2",
            "cwd": home.path().to_string_lossy(),
            "path": "client-keypair.json",
        }),
    )
    .await;
    assert_eq!(denied["type"], "rpc_error");
    assert_eq!(denied["payload"]["code"], "path_forbidden");

    // 8. Archive workspace preserves disk directory & updates workspace.archive.sync.
    let arch = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "a1",
            "workspaceId": ws_id,
        }),
    )
    .await;
    assert_eq!(arch["type"], "archive_workspace_response");
    assert!(project_dir.path().is_dir());
    assert!(project_dir.path().join("README.md").is_file());

    let arch_sync = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.archive.sync.request",
            "requestId": "s1",
            "args": {},
        }),
    )
    .await;
    assert_eq!(arch_sync["type"], "workspace.archive.sync.response");
    assert_eq!(
        arch_sync["payload"]["snapshot"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    server.shutdown().await;
}

#[test]
fn shared_daemon_state_initialize_fails_closed_before_publishing_on_corrupt_label_tx() {
    let home = TempDir::new().unwrap();
    fs::create_dir_all(labels_transaction_path(home.path()).parent().unwrap()).unwrap();
    fs::write(labels_transaction_path(home.path()), "{broken-2pc").unwrap();

    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_fail_closed".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));

    let err = match SharedDaemonState::initialize(
        db,
        access,
        Arc::new(ActiveSessionRegistry::new()),
        Arc::new(SessionDelivery::new()),
        home.path().to_path_buf(),
    ) {
        Ok(_) => panic!("startup must fail closed on corrupt label 2PC transaction file"),
        Err(e) => e,
    };
    assert_eq!(err.code(), CODE_WORKSPACE_LABEL_STORAGE_UNCERTAIN);
    assert_eq!(err.code(), "workspace_label_storage_uncertain");
}
