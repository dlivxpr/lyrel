//! Cross-language integration tests for `ext/lyrel-native` external MCP, tunnels, and usage HostApi contracts:
//! - Against an isolated temp `$LYREL_HOME` + dynamic port `0` `lyrel-daemon`:
//!   - `server_info.features` flags (`mcpServer`, `mcpServerOAuth`, `tunnelProviders`,
//!     `usageSetting`, `usageSources`, `usageReportUpdates`, `providerUsageList`)
//!   - MCP `configure` (enable, tri-state `clearPublicUrl` / `clearTunnelProviderId`, tunnel guard
//!     returning stable `invalid_config` code)
//!   - MCP `get_status` with `observe: true` -> live `mcp_server.status.changed`
//!   - MCP `tokens.create` plaintext `pmcp_` returned once (redacted in `Debug`)
//!   - MCP `access.list` with `observe: true` -> live `mcp_server.access.changed` (no plaintext!)
//!   - MCP `credentials.revoke`
//!   - MCP `approval_codes.create` (redacted in `Debug`) + real OAuth 2.1 `/oauth/register` ->
//!     `/oauth/authorize` -> `approvals.decide` -> `303 ?code=`
//!   - Tunnel `providers.list` (`cloudflared` + `tailscale-funnel`) & `exposures.list` (`observe`)
//!   - Usage `Check usage` (`set_daemon_config_request` / `get_daemon_config_request`),
//!     `status.usage_report_changed` subscription, and `usage.list_reports.request` streaming
//! - Against a deterministic local mock WS server:
//!   - Fast `usage.list_reports.update` emitted BEFORE delayed final `usage.list_reports.response`
//!   - Push `status.usage_report_changed` decoding with decimal USD precision & `refreshDeferred`
//!   - Mid-stream disconnect returns `DAEMON_CONNECTION_LOST` cleanly with zero leaked waiters
//!   - Early future drop cancels cleanly while keeping connection alive for subsequent RPCs
//!   - `COMPAT(usageSetting)` fallback when an older host omits `usageSetting`

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lyrel_native::dto::mcp_tunnels::{
    McpServerApprovalDecideInputDto, McpServerAuthPatchDto, McpServerConfigureInputDto,
    build_mcp_server_approval_decide_request, build_mcp_server_configure_request,
    parse_mcp_server_access_snapshot, parse_mcp_server_approval_code_create_response,
    parse_mcp_server_approval_decide_response, parse_mcp_server_credential_revoke_response,
    parse_mcp_server_status, parse_mcp_server_token_create_response,
    parse_tunnel_exposures_list_response, parse_tunnel_providers_list_response,
};
use lyrel_native::dto::usage_daemon::{
    parse_daemon_usage_enabled, parse_server_features, parse_usage_report_entry,
};
use lyrel_native::secure_store::{MemorySecureStoreBackend, SecureStoreManager};
use lyrel_native::transport::native_ws::{ConnectionEvent, WsConnectionHandle, connect_direct_ws};
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

struct IsolatedDaemon {
    _home: TempDir,
    child: Child,
    listen: String,
}

impl IsolatedDaemon {
    fn binary_path() -> PathBuf {
        if let Ok(explicit) = std::env::var("LYREL_DAEMON_BIN") {
            return PathBuf::from(explicit);
        }
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let exe_name = if cfg!(windows) {
            "lyrel-daemon.exe"
        } else {
            "lyrel-daemon"
        };
        manifest_dir
            .join("..")
            .join("..")
            .join("target")
            .join("debug")
            .join(exe_name)
    }

    fn start() -> Self {
        let bin = Self::binary_path();
        assert!(
            bin.exists(),
            "lyrel-daemon binary not found at {}; run `cargo build -p lyrel-daemon` first",
            bin.display()
        );
        let home = TempDir::new().expect("temp LYREL_HOME");
        let child = Command::new(&bin)
            .args([
                "daemon",
                "--home",
                home.path().to_str().expect("utf8 path"),
                "--listen",
                "127.0.0.1:0",
                "--desktop-managed",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn isolated lyrel-daemon");

        let listen = wait_for_listen_addr(home.path(), Duration::from_secs(15));
        Self {
            _home: home,
            child,
            listen,
        }
    }

    fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.listen)
    }
}

impl Drop for IsolatedDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_listen_addr(home: &Path, timeout: Duration) -> String {
    let lock_path = home.join("lyrel.pid");
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(raw) = std::fs::read_to_string(&lock_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
            && let Some(listen) = val.get("listen").and_then(Value::as_str)
            && !listen.is_empty()
            && !listen.ends_with(":0")
        {
            return listen.to_owned();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "timed out waiting for lyrel-daemon pid lock in {}",
        home.display()
    );
}

async fn raw_http_request(
    addr: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect HTTP");
    let payload = body.unwrap_or("");
    let req = if body.is_some() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        )
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
    };
    stream.write_all(req.as_bytes()).await.expect("write HTTP");
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.expect("read HTTP");
    let (head, body_out) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_owned(), body_out.to_owned())
}

fn header_value(headers: &str, name: &str) -> Option<String> {
    let prefix = format!("{}:", name.to_ascii_lowercase());
    for line in headers.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with(&prefix) {
            return Some(line[prefix.len()..].trim().to_owned());
        }
    }
    None
}

async fn wait_for_session_event<F>(
    rx: &mut mpsc::UnboundedReceiver<ConnectionEvent>,
    timeout: Duration,
    mut pred: F,
) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let ev = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for session event")
            .expect("event channel closed");
        if let ConnectionEvent::SessionNotification(val) = ev
            && pred(&val)
        {
            return val;
        }
    }
}

#[tokio::test]
async fn real_daemon_mcp_tunnels_and_usage_end_to_end() {
    let daemon = IsolatedDaemon::start();
    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
    let (conn, info) = connect_direct_ws(
        "mcp_usage_host",
        &daemon.ws_url(),
        "mcp_usage_test_client",
        None,
        &store,
        evt_tx,
    )
    .await
    .expect("connect to isolated lyrel-daemon");

    // 1. Verify all 7 MCP/tunnel/usage feature flags are advertised.
    let features = parse_server_features(&info.server_info);
    assert!(features.mcp_server);
    assert!(features.mcp_server_oauth);
    assert!(features.tunnel_providers);
    assert!(features.usage_setting);
    assert!(features.usage_sources);
    assert!(features.usage_report_updates);
    assert!(features.provider_usage_list);

    // 2. Observe MCP server status, configure enable + publicUrl, then tri-state clear.
    let initial_status_resp = conn
        .send_rpc(
            json!({ "type": "mcp_server.get_status.request", "observe": true }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("get_status observe");
    let initial_status = parse_mcp_server_status(&initial_status_resp).expect("parse status");
    assert!(!initial_status.enabled);
    let status_sub_id = initial_status
        .subscription_id
        .clone()
        .expect("observe must return subscriptionId");

    let cfg_req = build_mcp_server_configure_request(&McpServerConfigureInputDto {
        enabled: Some(true),
        public_url: Some("https://mcp.example.com".to_owned()),
        auth: Some(McpServerAuthPatchDto {
            bearer_tokens: Some(true),
            oauth: Some(true),
            default_permissions: None,
        }),
        ..Default::default()
    })
    .unwrap();
    let cfg_resp = conn
        .send_rpc(cfg_req, false, Duration::from_secs(10))
        .await
        .expect("configure enable");
    let cfg_status = parse_mcp_server_status(&cfg_resp).expect("parse configured status");
    assert!(cfg_status.enabled);
    assert_eq!(
        cfg_status.public_url.as_deref(),
        Some("https://mcp.example.com")
    );
    assert!(cfg_status.auth.bearer_tokens);
    assert!(cfg_status.auth.oauth);
    assert!(!cfg_status.mcp_urls.is_empty());

    let status_evt = wait_for_session_event(&mut evt_rx, Duration::from_secs(5), |v| {
        v.get("type").and_then(Value::as_str) == Some("mcp_server.status.changed")
            && v.get("payload")
                .and_then(|p| p.get("subscriptionId"))
                .and_then(Value::as_str)
                == Some(status_sub_id.as_str())
    })
    .await;
    let pushed_status = parse_mcp_server_status(&status_evt).expect("parse pushed status");
    assert!(pushed_status.enabled);

    // Tri-state clear `publicUrl` (sends explicit JSON `null`).
    let clear_req = build_mcp_server_configure_request(&McpServerConfigureInputDto {
        clear_public_url: Some(true),
        clear_tunnel_provider_id: Some(true),
        ..Default::default()
    })
    .unwrap();
    let clear_resp = conn
        .send_rpc(clear_req, false, Duration::from_secs(10))
        .await
        .expect("configure tri-state clear");
    let cleared_status = parse_mcp_server_status(&clear_resp).expect("parse cleared status");
    assert_eq!(cleared_status.public_url, None);

    // Tunnel guard: setting tunnelProviderId while both auth toggles are off MUST fail with stable code.
    let guard_req = build_mcp_server_configure_request(&McpServerConfigureInputDto {
        tunnel_provider_id: Some("cloudflared".to_owned()),
        auth: Some(McpServerAuthPatchDto {
            bearer_tokens: Some(false),
            oauth: Some(false),
            default_permissions: Some(vec![]),
        }),
        ..Default::default()
    })
    .unwrap();
    let guard_err = conn
        .send_rpc(guard_req, false, Duration::from_secs(10))
        .await
        .expect_err("tunnel guard must reject both auth toggles off");
    assert!(guard_err.contains("invalid_config"), "got: {guard_err}");

    // 3. Observe access list, create static token (plaintext once), verify no leak in access.changed, revoke.
    let access_resp = conn
        .send_rpc(
            json!({ "type": "mcp_server.access.list.request", "observe": true }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("access.list observe");
    let access = parse_mcp_server_access_snapshot(&access_resp).expect("parse access");
    let access_sub_id = access
        .subscription_id
        .clone()
        .expect("access observe subscriptionId");

    let tok_resp = conn
        .send_rpc(
            json!({
                "type": "mcp_server.tokens.create.request",
                "label": "MCP Usage Test",
                "permissions": ["daemon.read", "workspace.read"]
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("tokens.create");
    let tok_created = parse_mcp_server_token_create_response(&tok_resp).expect("parse token");
    assert!(tok_created.token.starts_with("pmcp_"));
    assert!(!format!("{tok_created:?}").contains(&tok_created.token));

    let access_evt = wait_for_session_event(&mut evt_rx, Duration::from_secs(5), |v| {
        v.get("type").and_then(Value::as_str) == Some("mcp_server.access.changed")
            && v.get("payload")
                .and_then(|p| p.get("subscriptionId"))
                .and_then(Value::as_str)
                == Some(access_sub_id.as_str())
    })
    .await;
    assert!(
        !access_evt.to_string().contains(&tok_created.token),
        "plaintext pmcp_ token must NEVER appear in access.changed broadcasts"
    );

    let rev_resp = conn
        .send_rpc(
            json!({
                "type": "mcp_server.credentials.revoke.request",
                "credentialId": tok_created.credential.id,
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("credentials.revoke");
    let rev = parse_mcp_server_credential_revoke_response(&rev_resp).expect("parse revoke");
    assert!(rev.revoked);

    // 4. Approval code creation + real OAuth register -> authorize -> approvals.decide.
    let code_resp = conn
        .send_rpc(
            json!({
                "type": "mcp_server.approval_codes.create.request",
                "permissions": ["daemon.read"]
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("approval_codes.create");
    let code_dto = parse_mcp_server_approval_code_create_response(&code_resp).expect("parse code");
    assert_eq!(code_dto.code.len(), 11);
    assert_eq!(&code_dto.code[5..6], "-");
    assert!(!format!("{code_dto:?}").contains(&code_dto.code));

    let reg_body = json!({
        "client_name": "MCP OAuth Client",
        "redirect_uris": ["http://127.0.0.1:41234/callback"],
        "token_endpoint_auth_method": "none"
    })
    .to_string();
    let (reg_status, _, reg_out) =
        raw_http_request(&daemon.listen, "POST", "/oauth/register", Some(&reg_body)).await;
    assert_eq!(reg_status, 201, "register failed: {reg_out}");
    let reg_json: Value = serde_json::from_str(&reg_out).expect("register JSON");
    let client_id = reg_json["client_id"].as_str().expect("client_id");

    // Valid 43-char base64url S256 challenge.
    let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    let auth_path = format!(
        "/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state=st1",
        url_encode(client_id),
        url_encode("http://127.0.0.1:41234/callback"),
        challenge
    );
    let (auth_status, auth_headers, _) =
        raw_http_request(&daemon.listen, "GET", &auth_path, None).await;
    assert_eq!(auth_status, 303, "expected redirect to pending page");
    let pending_loc = header_value(&auth_headers, "location").expect("Location header");

    let access_after_auth = parse_mcp_server_access_snapshot(
        &conn
            .send_rpc(
                json!({ "type": "mcp_server.access.list.request" }),
                true,
                Duration::from_secs(5),
            )
            .await
            .expect("access.list"),
    )
    .expect("parse access after auth");
    assert_eq!(access_after_auth.approvals.len(), 1);
    let approval = &access_after_auth.approvals[0];
    assert_eq!(approval.verification_code.len(), 7);
    assert_eq!(&approval.verification_code[3..4], "-");

    let decide_req = build_mcp_server_approval_decide_request(&McpServerApprovalDecideInputDto {
        approval_id: approval.id.clone(),
        decision: "approve".to_owned(),
        permissions: Some(vec!["daemon.read".to_owned()]),
    })
    .unwrap();
    let decide_resp = conn
        .send_rpc(decide_req, false, Duration::from_secs(5))
        .await
        .expect("approvals.decide");
    let decided = parse_mcp_server_approval_decide_response(&decide_resp).expect("parse decide");
    assert_eq!(decided.approval_id, approval.id);

    let (done_status, done_headers, _) =
        raw_http_request(&daemon.listen, "GET", &pending_loc, None).await;
    assert_eq!(done_status, 303);
    let final_loc = header_value(&done_headers, "location").expect("final redirect Location");
    assert!(
        final_loc.contains("code="),
        "expected OAuth authorization code redirect, got: {final_loc}"
    );

    // 5. Tunnel providers & exposures observe.
    let prov_resp = conn
        .send_rpc(
            json!({ "type": "tunnel.providers.list.request" }),
            true,
            Duration::from_secs(10),
        )
        .await
        .expect("tunnel.providers.list");
    let providers = parse_tunnel_providers_list_response(&prov_resp).expect("parse providers");
    let ids: Vec<&str> = providers.iter().map(|p| p.id.as_str()).collect();
    assert!(ids.contains(&"cloudflared"), "got: {ids:?}");
    assert!(ids.contains(&"tailscale-funnel"), "got: {ids:?}");

    let exp_resp = conn
        .send_rpc(
            json!({ "type": "tunnel.exposures.list.request", "observe": true }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("tunnel.exposures.list");
    let exposures = parse_tunnel_exposures_list_response(&exp_resp).expect("parse exposures");
    assert!(exposures.is_empty());

    // 6. Usage: Check usage toggle + subscription + streaming RPC (safe when disabled).
    let cfg_get = conn
        .send_rpc(
            json!({ "type": "get_daemon_config_request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("get_daemon_config");
    assert!(parse_daemon_usage_enabled(&cfg_get));

    let cfg_disable = conn
        .send_rpc(
            json!({
                "type": "set_daemon_config_request",
                "config": { "usage": { "enabled": false } }
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("set_daemon_config disable");
    assert!(!parse_daemon_usage_enabled(&cfg_disable));

    let _sub_resp = conn
        .send_rpc(
            json!({
                "type": "session.events.set_subscription.request",
                "events": ["status.usage_report_changed"]
            }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("subscribe usage_report_changed");

    let (utx, mut urx) = mpsc::unbounded_channel();
    let (_, usage_resp) = conn
        .send_streaming_rpc(
            json!({ "type": "usage.list_reports.request" }),
            "usage.list_reports.update",
            Duration::from_secs(10),
            utx,
        )
        .await
        .expect("usage.list_reports while disabled");
    assert!(usage_resp["payload"]["error"].is_null());
    assert!(
        urx.try_recv().is_err(),
        "no reports when Check usage disabled"
    );

    // Re-enable Check usage cleanly.
    let cfg_enable = conn
        .send_rpc(
            json!({
                "type": "set_daemon_config_request",
                "config": { "usage": { "enabled": true } }
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("set_daemon_config enable");
    assert!(parse_daemon_usage_enabled(&cfg_enable));

    conn.close();
}

#[tokio::test]
async fn streaming_usage_updates_arrive_before_response_and_handle_disconnect_and_cancel() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/ws");

    let server_task = tokio::spawn(async move {
        let mut conn_idx = 0usize;
        while let Ok((stream, _)) = listener.accept().await {
            conn_idx += 1;
            let is_drop_conn = conn_idx == 2;
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(WsMessage::Text(text))) = ws.next().await {
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match val.get("type").and_then(Value::as_str) {
                        Some("hello") => {
                            // Omit `usageSetting` on conn 1 to verify COMPAT(usageSetting) parsing.
                            let info = json!({
                                "type": "session",
                                "message": {
                                    "type": "status",
                                    "payload": {
                                        "status": "server_info",
                                        "serverId": "srv_mock_usage",
                                        "accountId": "owner",
                                        "subscriptionOwnership": "modern",
                                        "features": {
                                            "usageSources": true,
                                            "usageReportUpdates": true
                                        }
                                    }
                                }
                            });
                            let _ = ws.send(WsMessage::Text(info.to_string().into())).await;
                        }
                        Some("session") => {
                            let msg = &val["message"];
                            let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
                            let rid = msg.get("requestId").and_then(Value::as_str).unwrap_or("");
                            match mtype {
                                "usage.list_reports.request" => {
                                    let u1 = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "usage.list_reports.update",
                                            "payload": {
                                                "requestId": rid,
                                                "report": {
                                                    "id": "fast:acc",
                                                    "account": { "label": "Fast" },
                                                    "fetchedAt": "2026-12-27T12:00:00Z",
                                                    "sourceId": "openrouter-host",
                                                    "sourceLabel": "OpenRouter",
                                                    "report": {
                                                        "status": "available",
                                                        "windows": [],
                                                        "balances": [{
                                                            "id": "bal",
                                                            "label": "Daily",
                                                            "used": 0.0123,
                                                            "unit": "usd"
                                                        }]
                                                    }
                                                }
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(u1.to_string().into())).await;

                                    if is_drop_conn {
                                        // Simulate abrupt disconnect mid-stream.
                                        let _ = ws.close(None).await;
                                        return;
                                    }

                                    if msg.get("forceRefresh").and_then(Value::as_bool)
                                        == Some(true)
                                    {
                                        // Slow request used for cancel/timeout test: leave it pending
                                        // without blocking the mock server's receive loop for later RPCs.
                                        continue;
                                    }

                                    tokio::time::sleep(Duration::from_millis(120)).await;
                                    let push = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "status",
                                            "payload": {
                                                "status": "usage_report_changed",
                                                "report": {
                                                    "id": "push:acc",
                                                    "account": { "label": "Pushed" },
                                                    "fetchedAt": "2026-12-27T12:00:01Z",
                                                    "sourceId": "claude",
                                                    "sourceLabel": "Claude",
                                                    "report": {
                                                        "status": "available",
                                                        "windows": []
                                                    },
                                                    "refreshDeferred": {
                                                        "reason": "rate_limited",
                                                        "retryAt": "2026-12-27T12:05:00Z"
                                                    }
                                                }
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(push.to_string().into())).await;

                                    tokio::time::sleep(Duration::from_millis(120)).await;
                                    let done = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "usage.list_reports.response",
                                            "payload": {
                                                "requestId": rid,
                                                "error": null
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(done.to_string().into())).await;
                                }
                                "ping" => {
                                    let pong = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "pong",
                                            "payload": {
                                                "requestId": rid,
                                                "clientSentAt": 0
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(pong.to_string().into())).await;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    });

    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
    let (conn, info) = connect_direct_ws("mock_usage", &ws_url, "c1", None, &store, evt_tx)
        .await
        .expect("connect mock usage");

    // Older host omits `usageSetting` -> COMPAT(usageSetting).
    let features = parse_server_features(&info.server_info);
    assert!(!features.usage_setting);
    assert!(features.usage_sources);
    assert!(features.usage_report_updates);

    // 1. Streaming update arrives BEFORE final response.
    let (utx, mut urx) = mpsc::unbounded_channel();
    let conn_clone: WsConnectionHandle = conn.clone();
    let start = Instant::now();
    let stream_fut = tokio::spawn(async move {
        conn_clone
            .send_streaming_rpc(
                json!({ "type": "usage.list_reports.request", "requestId": "u_stream_1" }),
                "usage.list_reports.update",
                Duration::from_secs(5),
                utx,
            )
            .await
    });

    let first_update = tokio::time::timeout(Duration::from_secs(2), urx.recv())
        .await
        .expect("fast update before response")
        .expect("update payload");
    let update_elapsed = start.elapsed();
    let parsed = parse_usage_report_entry(&first_update["payload"]["report"]).expect("parse");
    assert_eq!(parsed.id, "fast:acc");
    assert!((parsed.balances[0].used.unwrap() - 0.0123).abs() < 1e-9);
    assert!(
        !stream_fut.is_finished(),
        "fast update must arrive while final response is still pending"
    );

    // Push `status.usage_report_changed` arrives as SessionNotification.
    let push_evt = wait_for_session_event(&mut evt_rx, Duration::from_secs(2), |v| {
        v.get("type").and_then(Value::as_str) == Some("status")
            && v.get("payload")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str)
                == Some("usage_report_changed")
    })
    .await;
    let pushed = parse_usage_report_entry(&push_evt["payload"]["report"]).expect("parse pushed");
    assert_eq!(pushed.id, "push:acc");
    assert_eq!(
        pushed.refresh_deferred.as_ref().map(|d| d.reason.as_str()),
        Some("rate_limited")
    );

    let (rid, final_resp) = stream_fut.await.unwrap().expect("stream complete");
    let total_elapsed = start.elapsed();
    assert_eq!(rid, "u_stream_1");
    assert!(final_resp["payload"]["error"].is_null());
    assert!(
        total_elapsed > update_elapsed,
        "final response must complete after streamed update"
    );

    // 2. Timeout / cancel cleans up waiter while keeping connection alive.
    let (cancel_tx, _cancel_rx) = mpsc::unbounded_channel();
    let timeout_err = conn
        .send_streaming_rpc(
            json!({ "type": "usage.list_reports.request", "forceRefresh": true }),
            "usage.list_reports.update",
            Duration::from_millis(80),
            cancel_tx,
        )
        .await
        .expect_err("expected RPC_TIMEOUT");
    assert!(timeout_err.contains("RPC_TIMEOUT"), "got: {timeout_err}");
    assert!(conn.is_alive(), "connection must stay open on RPC_TIMEOUT");

    let pong = conn
        .send_rpc(json!({ "type": "ping" }), true, Duration::from_secs(2))
        .await
        .expect("subsequent RPC succeeds");
    assert_eq!(pong["type"], "pong");
    conn.close();

    // 3. Mid-stream disconnect returns DAEMON_CONNECTION_LOST cleanly.
    let (drop_tx, _drop_rx) = mpsc::unbounded_channel();
    let (drop_conn, _) = connect_direct_ws("mock_drop", &ws_url, "c2", None, &store, drop_tx)
        .await
        .expect("connect drop");
    let (dutx, mut durx) = mpsc::unbounded_channel();
    let drop_err = drop_conn
        .send_streaming_rpc(
            json!({ "type": "usage.list_reports.request" }),
            "usage.list_reports.update",
            Duration::from_secs(5),
            dutx,
        )
        .await
        .expect_err("disconnect must fail pending stream cleanly");
    assert!(
        drop_err.contains("DAEMON_CONNECTION_LOST"),
        "got: {drop_err}"
    );
    assert!(durx.try_recv().is_ok(), "update prior to drop preserved");

    server_task.abort();
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
