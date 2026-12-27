//! Black-box WebSocket + HTTP E2E tests for Slice 3 Ticket 03:
//! - All 10 `FsInbound` / 11 `FsOutbound` Session RPCs (`file_explorer_request`,
//!   `fs.file.subscribe`/`unsubscribe`/`update`, `fs.file.write`, `fs.entry.{create,rename,duplicate,delete}`,
//!   `file_download_token_request`, `file.upload.request`).
//! - Optimistic write locking (`expectedModifiedAt` + `expectedRevision`) returning `stale_write_conflict`.
//! - Real-time `fs.file.update` backed by `FileObserverService` and `owned_subscriptions` cleanup.
//! - Single-handle `256 KiB` sequential backpressured streaming upload/download (`50 MiB` image cap,
//!   filename `<= 255B`).
//! - Hard rejection of `$LYREL_HOME` secrets, `client-keypair.json*` prefixes, `..` traversal,
//!   and symlink escapes across every FS/search/transfer boundary.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::file_guard::MAX_FILE_NAME_BYTES;
use lyrel_daemon::file_transfer::{MAX_IMAGE_UPLOAD_BYTES, TRANSFER_CHUNK_BYTES};
use lyrel_daemon::fs_service::CODE_STALE_WRITE_CONFLICT;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::binary::file_transfer::{
    FileBeginMetadata, FileEncoding, FileTransferFrame, encode_file_transfer_frame,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

async fn start_server(home: &TempDir) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_s3_03_test".to_owned(),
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
        .expect("SharedDaemonState::initialize"),
    );
    let config = HttpServerConfig {
        server_id: "srv_s3_03_test".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), config)
        .await
        .expect("bind server");
    (server, state)
}

async fn connect_admitted(addr: SocketAddr) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "test-client-s3-03",
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let txt = frame.into_text().unwrap();
    assert!(
        txt.contains("server_info"),
        "expected server_info, got {txt}"
    );
    ws
}

async fn send_rpc(ws: &mut WsStream, msg: Value) -> Value {
    let request_id = msg["requestId"].as_str().unwrap().to_owned();
    let env = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timeout waiting rpc response")
            .expect("stream ended")
            .expect("ws error");
        let parsed: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        let inner = parsed["message"].clone();
        if inner["payload"]["requestId"].as_str() == Some(request_id.as_str()) {
            return inner;
        }
    }
}

async fn wait_for_file_update(ws: &mut WsStream, subscription_id: &str) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timeout waiting fs.file.update")
            .expect("stream ended")
            .expect("ws error");
        let parsed: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        let inner = parsed["message"].clone();
        if inner["type"] == "fs.file.update"
            && inner["payload"]["subscriptionId"].as_str() == Some(subscription_id)
        {
            return inner;
        }
    }
}

async fn wait_until<F>(mut pred: F, timeout: Duration, label: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if pred() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for condition: {label}");
}

async fn raw_http_get_bytes(addr: SocketAddr, path: &str) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let sep = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head = String::from_utf8_lossy(&buf[..sep]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = buf[sep + 4..].to_vec();
    (status, head, body)
}

async fn raw_http_post_bytes(
    addr: SocketAddr,
    path: &str,
    file_name: &str,
    content_type: &str,
    payload: &[u8],
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let header = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nX-File-Name: {file_name}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes()).await.unwrap();
    for chunk in payload.chunks(64 * 1024) {
        stream.write_all(chunk).await.unwrap();
    }
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let sep = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head = String::from_utf8_lossy(&buf[..sep]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = String::from_utf8_lossy(&buf[sep + 4..]).into_owned();
    (status, body)
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn count_tmp_files(dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count()
}

#[tokio::test]
async fn fs_explorer_list_and_file_modes_with_conditional_read_binary_and_max_bytes() {
    let home = TempDir::new().unwrap();
    let ws_dir = TempDir::new().unwrap();
    fs::create_dir_all(ws_dir.path().join("src")).unwrap();
    fs::write(ws_dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(ws_dir.path().join("README.md"), "# Lyrel\n").unwrap();
    let bin_bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x00, 0x01, 0xff, 0xfe];
    fs::write(ws_dir.path().join("logo.png"), &bin_bytes).unwrap();
    // Plant a forbidden keypair file in the workspace; it must NEVER appear in listings.
    fs::write(ws_dir.path().join("client-keypair.json"), "{}").unwrap();
    fs::write(ws_dir.path().join("client-keypair.json-bak"), "{}").unwrap();

    let (server, _state) = start_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_admitted(addr).await;
    let cwd = ws_dir.path().to_string_lossy().into_owned();

    // 1. list mode returns sorted entries (directories first) and omits client-keypair.json*.
    let list = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "exp-list",
            "cwd": cwd,
            "mode": "list",
        }),
    )
    .await;
    assert_eq!(list["type"], "file_explorer_response");
    assert_eq!(list["payload"]["mode"], "list");
    let names: Vec<&str> = list["payload"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["src", "logo.png", "README.md"]);

    // 2. file mode reads UTF-8 text and returns revision + modifiedAt.
    let read = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "exp-file",
            "cwd": cwd,
            "path": "src/main.rs",
            "mode": "file",
        }),
    )
    .await;
    assert_eq!(read["type"], "file_explorer_response");
    assert_eq!(read["payload"]["content"], "fn main() {}\n");
    assert_eq!(read["payload"]["contentEncoding"], "utf-8");
    assert_eq!(read["payload"]["isBinary"], false);
    assert_eq!(read["payload"]["notModified"], false);
    let rev = read["payload"]["revision"].as_str().unwrap().to_owned();
    assert!(rev.starts_with("sha256:"));

    // 3. ifRevision matching returns notModified: true with no content field.
    let cond_hit = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "exp-cond-hit",
            "cwd": cwd,
            "path": "src/main.rs",
            "mode": "file",
            "ifRevision": rev,
        }),
    )
    .await;
    assert_eq!(cond_hit["type"], "file_explorer_response");
    assert_eq!(cond_hit["payload"]["notModified"], true);
    assert!(cond_hit["payload"].get("content").is_none());

    // 4. ifRevision mismatch returns full content.
    let cond_miss = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "exp-cond-miss",
            "cwd": cwd,
            "path": "src/main.rs",
            "mode": "file",
            "ifRevision": "sha256:0000",
        }),
    )
    .await;
    assert_eq!(cond_miss["type"], "file_explorer_response");
    assert_eq!(cond_miss["payload"]["notModified"], false);
    assert_eq!(cond_miss["payload"]["content"], "fn main() {}\n");

    // 5. maxBytes rejects oversized file before reading.
    let too_big = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "exp-max",
            "cwd": cwd,
            "path": "src/main.rs",
            "mode": "file",
            "maxBytes": 4,
        }),
    )
    .await;
    assert_eq!(too_big["type"], "rpc_error");
    assert_eq!(too_big["payload"]["code"], "file_too_large");

    // 6. Binary file without acceptBinary returns metadata only (`content: null`).
    let bin_meta = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "exp-bin-meta",
            "cwd": cwd,
            "path": "logo.png",
            "mode": "file",
            "acceptBinary": false,
        }),
    )
    .await;
    assert_eq!(bin_meta["type"], "file_explorer_response");
    assert_eq!(bin_meta["payload"]["isBinary"], true);
    assert_eq!(bin_meta["payload"]["contentEncoding"], "binary");
    assert!(bin_meta["payload"]["content"].is_null());

    // 7. Binary file with acceptBinary: true returns exact base64 bytes.
    let bin_full = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "exp-bin-full",
            "cwd": cwd,
            "path": "logo.png",
            "mode": "file",
            "acceptBinary": true,
        }),
    )
    .await;
    assert_eq!(bin_full["type"], "file_explorer_response");
    assert_eq!(bin_full["payload"]["isBinary"], true);
    assert_eq!(bin_full["payload"]["contentEncoding"], "base64");
    let decoded = BASE64_STANDARD
        .decode(bin_full["payload"]["content"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, bin_bytes);

    server.shutdown().await;
}

#[tokio::test]
async fn fs_file_write_optimistic_lock_utf8_base64_and_stale_write_conflict() {
    let home = TempDir::new().unwrap();
    let ws_dir = TempDir::new().unwrap();
    let file_path = ws_dir.path().join("notes.txt");
    fs::write(&file_path, "v1\n").unwrap();

    let (server, _state) = start_server(&home).await;
    let mut ws = connect_admitted(server.local_addr()).await;
    let cwd = ws_dir.path().to_string_lossy().into_owned();

    let initial = send_rpc(
        &mut ws,
        json!({
            "type": "file_explorer_request",
            "requestId": "w-init",
            "cwd": cwd,
            "path": "notes.txt",
            "mode": "file",
        }),
    )
    .await;
    let rev1 = initial["payload"]["revision"].as_str().unwrap().to_owned();
    let mod1 = initial["payload"]["modifiedAt"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Valid UTF-8 optimistic write succeeds and returns new revision.
    let ok_write = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.write.request",
            "requestId": "w-ok",
            "cwd": cwd,
            "path": "notes.txt",
            "content": "v2\n",
            "contentEncoding": "utf-8",
            "expectedModifiedAt": mod1,
            "expectedRevision": rev1,
        }),
    )
    .await;
    assert_eq!(ok_write["type"], "fs.file.write.response");
    let rev2 = ok_write["payload"]["revision"].as_str().unwrap().to_owned();
    let mod2 = ok_write["payload"]["modifiedAt"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(rev1, rev2);
    assert_eq!(fs::read_to_string(&file_path).unwrap(), "v2\n");

    // 2. Stale expectedRevision returns explicit stale_write_conflict without overwriting.
    let stale_rev = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.write.request",
            "requestId": "w-stale-rev",
            "cwd": cwd,
            "path": "notes.txt",
            "content": "overwrite-attempt\n",
            "expectedModifiedAt": mod2,
            "expectedRevision": rev1,
        }),
    )
    .await;
    assert_eq!(stale_rev["type"], "rpc_error");
    assert_eq!(stale_rev["payload"]["code"], CODE_STALE_WRITE_CONFLICT);
    assert_eq!(fs::read_to_string(&file_path).unwrap(), "v2\n");

    // 3. Stale expectedModifiedAt returns explicit stale_write_conflict without overwriting.
    let stale_mod = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.write.request",
            "requestId": "w-stale-mod",
            "cwd": cwd,
            "path": "notes.txt",
            "content": "overwrite-attempt-2\n",
            "expectedModifiedAt": "1999-01-01T00:00:00.000Z",
        }),
    )
    .await;
    assert_eq!(stale_mod["type"], "rpc_error");
    assert_eq!(stale_mod["payload"]["code"], CODE_STALE_WRITE_CONFLICT);
    assert_eq!(fs::read_to_string(&file_path).unwrap(), "v2\n");

    // 4. Base64 write persists exact binary bytes.
    let raw_bytes: Vec<u8> = vec![0x00, 0x01, 0x02, 0xfe, 0xff];
    let b64_write = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.write.request",
            "requestId": "w-b64",
            "cwd": cwd,
            "path": "notes.txt",
            "content": BASE64_STANDARD.encode(&raw_bytes),
            "contentEncoding": "base64",
            "expectedModifiedAt": mod2,
            "expectedRevision": rev2,
        }),
    )
    .await;
    assert_eq!(b64_write["type"], "fs.file.write.response");
    assert_eq!(fs::read(&file_path).unwrap(), raw_bytes);
    let rev3 = b64_write["payload"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let mod3 = b64_write["payload"]["modifiedAt"]
        .as_str()
        .unwrap()
        .to_owned();

    // 5. Invalid encoding rejected.
    let bad_enc = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.write.request",
            "requestId": "w-bad-enc",
            "cwd": cwd,
            "path": "notes.txt",
            "content": "!!!not-base64!!!",
            "contentEncoding": "base64",
            "expectedModifiedAt": mod3,
            "expectedRevision": rev3,
        }),
    )
    .await;
    assert_eq!(bad_enc["type"], "rpc_error");
    assert_eq!(bad_enc["payload"]["code"], "invalid_encoding");

    // 6. External deletion triggers stale_write_conflict and does NOT recreate the file.
    fs::remove_file(&file_path).unwrap();
    let deleted_conflict = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.write.request",
            "requestId": "w-deleted",
            "cwd": cwd,
            "path": "notes.txt",
            "content": "zombie\n",
            "expectedModifiedAt": mod3,
            "expectedRevision": rev3,
        }),
    )
    .await;
    assert_eq!(deleted_conflict["type"], "rpc_error");
    assert_eq!(
        deleted_conflict["payload"]["code"],
        CODE_STALE_WRITE_CONFLICT
    );
    assert!(!file_path.exists());

    server.shutdown().await;
}

#[tokio::test]
async fn fs_entry_crud_create_rename_duplicate_delete_and_collisions() {
    let home = TempDir::new().unwrap();
    let ws_dir = TempDir::new().unwrap();
    let (server, _state) = start_server(&home).await;
    let mut ws = connect_admitted(server.local_addr()).await;
    let cwd = ws_dir.path().to_string_lossy().into_owned();

    // Create directory and file.
    let mk_dir = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.create.request",
            "requestId": "c1",
            "cwd": cwd,
            "parentPath": "",
            "name": "docs",
            "kind": "directory",
        }),
    )
    .await;
    assert_eq!(mk_dir["type"], "fs.entry.create.response");
    assert_eq!(mk_dir["payload"]["path"], "docs");

    let mk_file = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.create.request",
            "requestId": "c2",
            "cwd": cwd,
            "parentPath": "docs",
            "name": "guide.md",
            "kind": "file",
        }),
    )
    .await;
    assert_eq!(mk_file["type"], "fs.entry.create.response");
    assert_eq!(mk_file["payload"]["path"], "docs/guide.md");
    fs::write(ws_dir.path().join("docs/guide.md"), "hello guide").unwrap();

    // Duplicate creation fails with already_exists.
    let dup_create = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.create.request",
            "requestId": "c3",
            "cwd": cwd,
            "parentPath": "docs",
            "name": "guide.md",
            "kind": "file",
        }),
    )
    .await;
    assert_eq!(dup_create["type"], "rpc_error");
    assert_eq!(dup_create["payload"]["code"], "already_exists");

    // Rename file.
    let renamed = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.rename.request",
            "requestId": "r1",
            "cwd": cwd,
            "path": "docs/guide.md",
            "name": "manual.md",
        }),
    )
    .await;
    assert_eq!(renamed["type"], "fs.entry.rename.response");
    assert_eq!(renamed["payload"]["path"], "docs/manual.md");
    assert_eq!(
        fs::read_to_string(ws_dir.path().join("docs/manual.md")).unwrap(),
        "hello guide"
    );

    // Duplicate file twice -> `manual copy.md` and `manual copy 2.md`.
    let copy1 = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.duplicate.request",
            "requestId": "d1",
            "cwd": cwd,
            "path": "docs/manual.md",
        }),
    )
    .await;
    assert_eq!(copy1["type"], "fs.entry.duplicate.response");
    assert_eq!(copy1["payload"]["path"], "docs/manual copy.md");
    assert_eq!(
        fs::read_to_string(ws_dir.path().join("docs/manual copy.md")).unwrap(),
        "hello guide"
    );

    let copy2 = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.duplicate.request",
            "requestId": "d2",
            "cwd": cwd,
            "path": "docs/manual.md",
        }),
    )
    .await;
    assert_eq!(copy2["type"], "fs.entry.duplicate.response");
    assert_eq!(copy2["payload"]["path"], "docs/manual copy 2.md");

    // Rename collision fails with already_exists.
    let ren_collision = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.rename.request",
            "requestId": "r2",
            "cwd": cwd,
            "path": "docs/manual copy 2.md",
            "name": "manual.md",
        }),
    )
    .await;
    assert_eq!(ren_collision["type"], "rpc_error");
    assert_eq!(ren_collision["payload"]["code"], "already_exists");

    // Duplicate directory recursively.
    let dir_copy = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.duplicate.request",
            "requestId": "d3",
            "cwd": cwd,
            "path": "docs",
        }),
    )
    .await;
    assert_eq!(dir_copy["type"], "fs.entry.duplicate.response");
    assert_eq!(dir_copy["payload"]["path"], "docs copy");
    assert_eq!(
        fs::read_to_string(ws_dir.path().join("docs copy/manual.md")).unwrap(),
        "hello guide"
    );

    // Delete file and directory.
    let del_file = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.delete.request",
            "requestId": "del1",
            "cwd": cwd,
            "path": "docs/manual copy 2.md",
        }),
    )
    .await;
    assert_eq!(del_file["type"], "fs.entry.delete.response");
    assert_eq!(del_file["payload"]["deleted"], true);
    assert!(!ws_dir.path().join("docs/manual copy 2.md").exists());

    let del_dir = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.delete.request",
            "requestId": "del2",
            "cwd": cwd,
            "path": "docs copy",
        }),
    )
    .await;
    assert_eq!(del_dir["type"], "fs.entry.delete.response");
    assert!(!ws_dir.path().join("docs copy").exists());

    // Filename > 255 bytes rejected on create.
    let overlong_name = "a".repeat(MAX_FILE_NAME_BYTES + 1);
    let too_long = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.create.request",
            "requestId": "c-long",
            "cwd": cwd,
            "parentPath": "",
            "name": overlong_name,
            "kind": "file",
        }),
    )
    .await;
    assert_eq!(too_long["type"], "rpc_error");
    assert_eq!(too_long["payload"]["code"], "path_forbidden");

    server.shutdown().await;
}

#[tokio::test]
async fn fs_file_subscribe_emits_live_update_and_cleans_up_on_unsubscribe_and_disconnect() {
    let home = TempDir::new().unwrap();
    let ws_dir = TempDir::new().unwrap();
    let target = ws_dir.path().join("watched.txt");
    fs::write(&target, "initial content").unwrap();

    let (server, state) = start_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_admitted(addr).await;
    let cwd = ws_dir.path().to_string_lossy().into_owned();

    // Modern mode rejects client-supplied subscriptionId.
    let bad_sub = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.subscribe.request",
            "requestId": "sub-bad",
            "cwd": cwd,
            "path": "watched.txt",
            "subscriptionId": "client-picked",
        }),
    )
    .await;
    assert_eq!(bad_sub["type"], "rpc_error");
    assert_eq!(bad_sub["payload"]["code"], "invalid_subscription_id");

    // Valid subscription assigns server UUID and returns initial version.
    let sub = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.subscribe.request",
            "requestId": "sub-1",
            "cwd": cwd,
            "path": "watched.txt",
        }),
    )
    .await;
    assert_eq!(sub["type"], "fs.file.subscribe.response");
    let sub_id = sub["payload"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let initial_rev = sub["payload"]["version"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(state.fs_subscriptions.active_file_subscription_count(), 1);
    assert_eq!(state.file_observer.active_subscription_count().await, 1);

    // External modification emits live fs.file.update with new revision.
    fs::write(&target, "externally updated content").unwrap();
    let update = wait_for_file_update(&mut ws, &sub_id).await;
    assert_eq!(update["type"], "fs.file.update");
    assert_eq!(update["payload"]["path"], "watched.txt");
    let updated_rev = update["payload"]["version"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(updated_rev, initial_rev);

    // External deletion emits deleted: true.
    fs::remove_file(&target).unwrap();
    let del_update = wait_for_file_update(&mut ws, &sub_id).await;
    assert_eq!(del_update["payload"]["deleted"], true);
    assert!(del_update["payload"]["version"].is_null());

    // Explicit unsubscribe awaits barrier and removes both subscription and observer.
    let unsub = send_rpc(
        &mut ws,
        json!({
            "type": "fs.file.unsubscribe.request",
            "requestId": "unsub-1",
            "subscriptionId": sub_id,
        }),
    )
    .await;
    assert_eq!(unsub["type"], "fs.file.unsubscribe.response");
    assert_eq!(unsub["payload"]["unsubscribed"], true);
    assert_eq!(state.fs_subscriptions.active_file_subscription_count(), 0);
    assert_eq!(state.file_observer.active_subscription_count().await, 0);

    // Disconnecting a second WS client automatically cleans up owned_subscriptions & observer.
    fs::write(&target, "second session").unwrap();
    let mut ws2 = connect_admitted(addr).await;
    let sub2 = send_rpc(
        &mut ws2,
        json!({
            "type": "fs.file.subscribe.request",
            "requestId": "sub-2",
            "cwd": cwd,
            "path": "watched.txt",
        }),
    )
    .await;
    assert_eq!(sub2["type"], "fs.file.subscribe.response");
    assert_eq!(state.fs_subscriptions.active_file_subscription_count(), 1);
    assert_eq!(state.file_observer.active_subscription_count().await, 1);

    drop(ws2);
    wait_until(
        || state.fs_subscriptions.active_file_subscription_count() == 0,
        Duration::from_secs(3),
        "disconnect cleans up fs_subscriptions",
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if state.file_observer.active_subscription_count().await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state.file_observer.active_subscription_count().await, 0);

    server.shutdown().await;
}

#[tokio::test]
async fn streaming_file_transfer_256k_multi_chunk_upload_download_and_caps() {
    let home = TempDir::new().unwrap();
    let ws_dir = TempDir::new().unwrap();
    let (server, _state) = start_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_admitted(addr).await;
    let cwd = ws_dir.path().to_string_lossy().into_owned();

    // 1. file.upload.request advertises 256 KiB chunking, allows 50 MiB images, rejects > 50 MiB.
    let img_ok = send_rpc(
        &mut ws,
        json!({
            "type": "file.upload.request",
            "requestId": "up-img-ok",
            "fileName": "photo.png",
            "mimeType": "image/png",
            "size": MAX_IMAGE_UPLOAD_BYTES as u64,
            "modifiedAt": "2026-12-27T00:00:00.000Z",
        }),
    )
    .await;
    assert_eq!(img_ok["type"], "file.upload.response");
    assert_eq!(img_ok["payload"]["ready"], true);
    assert_eq!(img_ok["payload"]["chunkBytes"], TRANSFER_CHUNK_BYTES);

    let img_too_big = send_rpc(
        &mut ws,
        json!({
            "type": "file.upload.request",
            "requestId": "up-img-big",
            "fileName": "photo.png",
            "mimeType": "image/png",
            "size": (MAX_IMAGE_UPLOAD_BYTES as u64) + 1,
            "modifiedAt": "2026-12-27T00:00:00.000Z",
        }),
    )
    .await;
    assert_eq!(img_too_big["type"], "rpc_error");
    assert_eq!(img_too_big["payload"]["code"], "file_too_large");

    // Filename > 255B rejected on file.upload.request.
    let long_name = format!("{}.bin", "x".repeat(MAX_FILE_NAME_BYTES));
    let long_err = send_rpc(
        &mut ws,
        json!({
            "type": "file.upload.request",
            "requestId": "up-long",
            "fileName": long_name,
            "mimeType": "application/octet-stream",
            "size": 10,
            "modifiedAt": "2026-12-27T00:00:00.000Z",
        }),
    )
    .await;
    assert_eq!(long_err["type"], "rpc_error");
    assert_eq!(long_err["payload"]["code"], "path_forbidden");

    // 2. Binary WS upload of 1 MiB + 123 B across 256 KiB chunks.
    let payload: Vec<u8> = (0..(1024 * 1024 + 123))
        .map(|i| ((i * 31 + 17) & 0xff) as u8)
        .collect();
    let expected_hash = sha256_hex(&payload);

    let begin = encode_file_transfer_frame(&FileTransferFrame::Begin {
        request_id: "stream-up-1".to_owned(),
        metadata: FileBeginMetadata {
            mime: "application/octet-stream".to_owned(),
            size: payload.len() as u64,
            encoding: FileEncoding::Binary,
            modified_at: "2026-12-27T00:00:00.000Z".to_owned(),
            revision: None,
            file_name: Some("bundle.bin".to_owned()),
        },
    })
    .unwrap();
    ws.send(Message::Binary(begin)).await.unwrap();
    for chunk in payload.chunks(TRANSFER_CHUNK_BYTES) {
        let frame = encode_file_transfer_frame(&FileTransferFrame::Chunk {
            request_id: "stream-up-1".to_owned(),
            payload: Bytes::copy_from_slice(chunk),
        })
        .unwrap();
        ws.send(Message::Binary(frame)).await.unwrap();
    }
    let end = encode_file_transfer_frame(&FileTransferFrame::End {
        request_id: "stream-up-1".to_owned(),
    })
    .unwrap();
    ws.send(Message::Binary(end)).await.unwrap();

    let up_frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let up_msg: Value = serde_json::from_str(up_frame.to_text().unwrap()).unwrap();
    assert_eq!(up_msg["message"]["type"], "file.upload.response");
    assert_eq!(up_msg["message"]["payload"]["size"], payload.len() as u64);
    let stored_path = up_msg["message"]["payload"]["storedPath"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(sha256_hex(&fs::read(&stored_path).unwrap()), expected_hash);
    assert_eq!(count_tmp_files(&home.path().join("uploads")), 0);

    // 3. Download token streams back 1 MiB + 123 B byte-for-byte; token is single-use.
    let tok_resp = send_rpc(
        &mut ws,
        json!({
            "type": "file_download_token_request",
            "requestId": "dl-tok-1",
            "cwd": cwd,
            "path": stored_path,
        }),
    )
    .await;
    assert_eq!(tok_resp["type"], "file_download_token_response");
    let token = tok_resp["payload"]["token"].as_str().unwrap().to_owned();

    let (status, head, dl_bytes) =
        raw_http_get_bytes(addr, &format!("/api/files/download?token={token}")).await;
    assert_eq!(status, 200);
    assert!(
        head.to_ascii_lowercase()
            .contains(&format!("content-length: {}", payload.len()))
    );
    assert_eq!(dl_bytes.len(), payload.len());
    assert_eq!(sha256_hex(&dl_bytes), expected_hash);

    let (replay_status, _, _) =
        raw_http_get_bytes(addr, &format!("/api/files/download?token={token}")).await;
    assert_eq!(replay_status, 404);

    // 4. HTTP streaming upload works for 600 KiB and rejects client-keypair.json-bak / > 255B.
    let http_payload: Vec<u8> = (0..(600 * 1024)).map(|i| (i % 251) as u8).collect();
    let (up_status, up_body) = raw_http_post_bytes(
        addr,
        "/api/files/upload",
        "archive.bin",
        "application/octet-stream",
        &http_payload,
    )
    .await;
    assert_eq!(up_status, 200, "body={up_body}");
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    let http_stored = up_json["storedPath"].as_str().unwrap();
    assert_eq!(fs::read(http_stored).unwrap(), http_payload);

    let (bad_key_status, _) = raw_http_post_bytes(
        addr,
        "/api/files/upload",
        "client-keypair.json-bak",
        "application/json",
        b"{}",
    )
    .await;
    assert_eq!(bad_key_status, 403);

    let (bad_len_status, _) = raw_http_post_bytes(
        addr,
        "/api/files/upload",
        &"z".repeat(MAX_FILE_NAME_BYTES + 1),
        "text/plain",
        b"hi",
    )
    .await;
    assert_eq!(bad_len_status, 403);

    // 5. Aborting an incomplete binary WS upload on disconnect cleans up partial `.tmp` file.
    let mut ws_drop = connect_admitted(addr).await;
    let partial_begin = encode_file_transfer_frame(&FileTransferFrame::Begin {
        request_id: "partial-1".to_owned(),
        metadata: FileBeginMetadata {
            mime: "application/octet-stream".to_owned(),
            size: 1024,
            encoding: FileEncoding::Binary,
            modified_at: "2026-12-27T00:00:00.000Z".to_owned(),
            revision: None,
            file_name: Some("partial.bin".to_owned()),
        },
    })
    .unwrap();
    let partial_chunk = encode_file_transfer_frame(&FileTransferFrame::Chunk {
        request_id: "partial-1".to_owned(),
        payload: Bytes::from(vec![7u8; 256]),
    })
    .unwrap();
    ws_drop.send(Message::Binary(partial_begin)).await.unwrap();
    ws_drop.send(Message::Binary(partial_chunk)).await.unwrap();
    drop(ws_drop);
    wait_until(
        || count_tmp_files(&home.path().join("uploads")) == 0,
        Duration::from_secs(3),
        "aborted binary upload cleans up .tmp file",
    )
    .await;

    server.shutdown().await;
}

#[tokio::test]
async fn fs_security_hard_rejects_secrets_keypair_prefixes_traversal_and_symlinks() {
    let home = TempDir::new().unwrap();
    let ws_dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    fs::write(home.path().join("daemon-keypair.json"), "secret").unwrap();
    fs::write(home.path().join("client-keypair.json"), "secret").unwrap();
    fs::write(home.path().join("local-credential"), "secret").unwrap();
    fs::create_dir_all(home.path().join("terminal-worker")).unwrap();
    fs::write(home.path().join("terminal-worker/tok"), "secret").unwrap();
    fs::write(outside.path().join("outside.txt"), "nope").unwrap();
    fs::write(ws_dir.path().join("client-keypair.json-copy"), "nope").unwrap();
    fs::write(ws_dir.path().join(".client-keypair.json.tmp"), "nope").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(
            home.path().join("daemon-keypair.json"),
            ws_dir.path().join("link-secret"),
        )
        .unwrap();
        symlink(
            outside.path().join("outside.txt"),
            ws_dir.path().join("link-outside"),
        )
        .unwrap();
        symlink(
            home.path().join("missing-secret-client-keypair.json"),
            ws_dir.path().join("link-dangling-keypair"),
        )
        .unwrap();
    }

    let (server, _state) = start_server(&home).await;
    let mut ws = connect_admitted(server.local_addr()).await;
    let cwd = ws_dir.path().to_string_lossy().into_owned();
    let home_cwd = home.path().to_string_lossy().into_owned();

    // Forbidden targets inside workspace.
    #[cfg(unix)]
    let bad_ws_paths: [&str; 8] = [
        "../outside.txt",
        "sub\\file.txt",
        "client-keypair.json",
        "client-keypair.json-copy",
        ".client-keypair.json.tmp",
        "link-secret",
        "link-outside",
        "link-dangling-keypair",
    ];
    #[cfg(not(unix))]
    let bad_ws_paths: [&str; 5] = [
        "../outside.txt",
        "sub\\file.txt",
        "client-keypair.json",
        "client-keypair.json-copy",
        ".client-keypair.json.tmp",
    ];

    for (idx, bad) in bad_ws_paths.iter().enumerate() {
        let r = send_rpc(
            &mut ws,
            json!({
                "type": "file_explorer_request",
                "requestId": format!("sec-exp-{idx}"),
                "cwd": cwd,
                "path": bad,
                "mode": "file",
            }),
        )
        .await;
        assert_eq!(r["type"], "rpc_error", "expected reject for explorer {bad}");
        assert_eq!(r["payload"]["code"], "path_forbidden", "bad={bad}");

        let w = send_rpc(
            &mut ws,
            json!({
                "type": "fs.file.write.request",
                "requestId": format!("sec-wr-{idx}"),
                "cwd": cwd,
                "path": bad,
                "content": "pwn",
                "expectedModifiedAt": "",
            }),
        )
        .await;
        assert_eq!(w["type"], "rpc_error", "expected reject for write {bad}");
        assert_eq!(w["payload"]["code"], "path_forbidden", "bad={bad}");

        let s = send_rpc(
            &mut ws,
            json!({
                "type": "fs.file.subscribe.request",
                "requestId": format!("sec-sub-{idx}"),
                "cwd": cwd,
                "path": bad,
            }),
        )
        .await;
        assert_eq!(
            s["type"], "rpc_error",
            "expected reject for subscribe {bad}"
        );
        assert_eq!(s["payload"]["code"], "path_forbidden", "bad={bad}");

        let dl = send_rpc(
            &mut ws,
            json!({
                "type": "file_download_token_request",
                "requestId": format!("sec-dl-{idx}"),
                "cwd": cwd,
                "path": bad,
            }),
        )
        .await;
        assert_eq!(
            dl["type"], "rpc_error",
            "expected reject for download {bad}"
        );
        assert_eq!(dl["payload"]["code"], "path_forbidden", "bad={bad}");

        let del = send_rpc(
            &mut ws,
            json!({
                "type": "fs.entry.delete.request",
                "requestId": format!("sec-del-{idx}"),
                "cwd": cwd,
                "path": bad,
            }),
        )
        .await;
        assert_eq!(del["type"], "rpc_error", "expected reject for delete {bad}");
        assert_eq!(del["payload"]["code"], "path_forbidden", "bad={bad}");
    }

    // Direct $LYREL_HOME browsing & secrets MUST be refused.
    for (idx, secret) in [
        "daemon-keypair.json",
        "client-keypair.json",
        "local-credential",
        "terminal-worker/tok",
    ]
    .iter()
    .enumerate()
    {
        let r = send_rpc(
            &mut ws,
            json!({
                "type": "file_explorer_request",
                "requestId": format!("home-sec-{idx}"),
                "cwd": home_cwd,
                "path": secret,
                "mode": "file",
            }),
        )
        .await;
        assert_eq!(r["type"], "rpc_error");
        assert_eq!(r["payload"]["code"], "path_forbidden");
    }

    // directory_suggestions rejects traversal and $LYREL_HOME.
    let home_suggest = send_rpc(
        &mut ws,
        json!({
            "type": "directory_suggestions_request",
            "requestId": "dir-home",
            "cwd": home_cwd,
            "query": "",
        }),
    )
    .await;
    assert_eq!(home_suggest["type"], "rpc_error");
    assert_eq!(home_suggest["payload"]["code"], "path_forbidden");

    let trav_suggest = send_rpc(
        &mut ws,
        json!({
            "type": "directory_suggestions_request",
            "requestId": "dir-trav",
            "cwd": cwd,
            "query": "../outside.txt",
        }),
    )
    .await;
    assert_eq!(trav_suggest["type"], "directory_suggestions_response");
    assert!(
        trav_suggest["payload"]["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Create/rename with forbidden keypair prefix rejected.
    let bad_create = send_rpc(
        &mut ws,
        json!({
            "type": "fs.entry.create.request",
            "requestId": "bad-cr",
            "cwd": cwd,
            "parentPath": "",
            "name": "client-keypair.json-bak",
            "kind": "file",
        }),
    )
    .await;
    assert_eq!(bad_create["type"], "rpc_error");
    assert_eq!(bad_create["payload"]["code"], "path_forbidden");

    server.shutdown().await;
}
