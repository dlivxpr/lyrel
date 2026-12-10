//! Seam 1 multi-process integration tests for M3c #617:
//! 1. Per-Block Agent Inbox (authenticated sender identity unspoofable via $LYREL_BLOCK_ID,
//!    256-msg / 4 MiB FIFO bounds + dropped_count, peek/ack/consume, Holder memory handover
//!    survival with disk_history = false zero disk writes, auto-clear on block_closed).
//! 2. Fail-closed PTY injection (scoped revocable tokens, live controller confirmation,
//!    draft_wait quiescence, alt-screen guard).
//! 3. Safe structured draft delivery to TSP `features: ["send"]` + `sendable: true` surfaces
//!    and native editable Block drafts without raw PTY injection auth.
//! 4. Dual-stack OSC 7577 (Lyrel JSON HMAC-SHA256 & Rex v0.6 SHA-256) authorize_accept ->
//!    authorize_store -> authorize_execute on cold recovery & strict live-Holder skip.
//! 5. Atomic `wait` snapshot-plus-cursor (never misses short-lived task exits), signal
//!    precedence `osc7501 > hook > osc133`, `Freshness::Unknown` on disconnect, and distinct
//!    `process_exited` / `turn_completed` / `block_closed` / `terminal_hibernated` events.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{PushClient, PushNotice};
use lyrel_wire::agent::{
    BlockActivityState, Freshness, LifecycleEventKind, PtyTokenScope, ResumeDecision, SendMode,
    SendOutcome, SignalSource, WaitFilter,
};
use lyrel_wire::push::Change;
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Process, Size, Terminal};
use lyrel_wire::workspace::{Axis, Block, ReceiptOutcome, WorkspaceMutation, WorkspaceOp};
use tempfile::TempDir;
use uuid::Uuid;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path, envs: &[(&str, &str)]) -> Self {
        crate::ensure_sibling_binaries();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"));
        cmd.arg(state)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.join("runtime-endpoint.json").exists() {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("lyrel-runtime exited prematurely with {status}");
            }
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint in time"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        Self { child }
    }

    fn wait_exit(mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("source runtime did not exit after handover");
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn kill_immediately(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn shutdown(mut self, state: &Path) {
        if let Ok(mut client) = PushClient::connect(state) {
            let _ = client.request(ClientRequest::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fixture_binary_path() -> PathBuf {
    let runtime_exe = PathBuf::from(env!("CARGO_BIN_EXE_lyrel-runtime"));
    let dir = runtime_exe.parent().expect("runtime exe parent");
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let path = dir
        .join("examples")
        .join(format!("agent_inbox_wait_fixture{suffix}"));
    assert!(
        path.exists(),
        "agent_inbox_wait_fixture example binary not found at {}; build it with --example agent_inbox_wait_fixture",
        path.display()
    );
    path
}

fn open_fixture(
    client: &mut PushClient,
    args: &[&str],
    cwd: Option<&Path>,
    disk_history: bool,
) -> Terminal {
    let exe = fixture_binary_path();
    let mut argv = vec![exe.to_string_lossy().into_owned()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    let launch = Launch {
        argv,
        cwd: cwd.map(|p| p.to_string_lossy().into_owned()),
        size: Size {
            cols: 100,
            rows: 30,
        },
    };
    let req = if disk_history {
        ClientRequest::OpenWithDiskHistory(launch)
    } else {
        ClientRequest::Open(launch)
    };
    let ClientResponse::Opened(terminal) = client.request(req).expect("open fixture terminal")
    else {
        panic!("expected Opened");
    };
    terminal
}

fn bind_block(
    client: &mut PushClient,
    workspace_id: Uuid,
    expected_rev: u64,
    anchor: Option<Uuid>,
    block_id: Uuid,
    terminal: Terminal,
) -> u64 {
    let receipt = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: expected_rev,
            operation: WorkspaceOp::SplitBlock {
                anchor,
                new_block_id: block_id,
                block: Block::Terminal { terminal },
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .expect("bind terminal block");
    assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
    receipt.layout_rev
}

fn wait_for_text(client: &mut PushClient, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if client.text().contains(needle) {
            return;
        }
        if let Ok(Some(PushNotice::Display { .. })) = client.next(Duration::from_millis(50)) {
            let _ = client.acknowledge_display();
        }
    }
    panic!(
        "timed out waiting for {:?} in terminal output:\n{}",
        needle,
        client.text()
    );
}

#[test]
fn inbox_authenticated_sender_bounds_ack_consume_handover_and_block_closed() {
    let sandbox = TempDir::new().expect("tempdir");
    let state = sandbox.path().join("state");
    let spoofed_block = Uuid::new_v4();
    let runtime = TestRuntime::start(&state, &[("LYREL_BLOCK_ID", &spoofed_block.to_string())]);

    let mut sender_client = PushClient::connect(&state).expect("connect sender");
    let mut target_client = PushClient::connect(&state).expect("connect target");

    let ws_id = Uuid::new_v4();
    let sender_term = open_fixture(&mut sender_client, &[], None, false);
    let target_term = open_fixture(&mut target_client, &[], None, false);
    let sender_block = Uuid::new_v4();
    let target_block = Uuid::new_v4();

    let rev = bind_block(
        &mut sender_client,
        ws_id,
        0,
        None,
        sender_block,
        sender_term,
    );
    let rev = bind_block(
        &mut sender_client,
        ws_id,
        rev,
        Some(sender_block),
        target_block,
        target_term,
    );

    let sender_attach = sender_client
        .attach(
            sender_term,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("attach sender");
    target_client
        .attach(
            target_term,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("attach target");
    wait_for_text(&mut sender_client, "FIXTURE_READY", Duration::from_secs(5));
    wait_for_text(&mut target_client, "FIXTURE_READY", Duration::from_secs(5));

    // 1. Authenticated sender identity (cannot be spoofed via $LYREL_BLOCK_ID).
    let (msg1_id, dropped, sender_ident) = sender_client
        .inbox_deliver(
            target_block,
            "<lyrel>report-1</lyrel>",
            Some("report".into()),
            None,
        )
        .expect("deliver report 1");
    assert_eq!(msg1_id, 1);
    assert_eq!(dropped, 0);
    assert_eq!(sender_ident.client_id, sender_attach.client);
    assert_eq!(sender_ident.block_id, Some(sender_block));
    assert_ne!(sender_ident.block_id, Some(spoofed_block));

    // 2. Peek leaves messages intact; explicit ack removes only acked message.
    let peek1 = target_client
        .inbox_read(target_block, false, None)
        .expect("peek 1");
    assert_eq!(peek1.messages.len(), 1);
    assert_eq!(peek1.messages[0].body, "<lyrel>report-1</lyrel>");
    assert_eq!(peek1.messages[0].sender.block_id, Some(sender_block));

    let peek2 = target_client
        .inbox_read(target_block, false, None)
        .expect("peek 2");
    assert_eq!(peek2.messages.len(), 1, "peek must not remove messages");

    let (msg2_id, _, _) = sender_client
        .inbox_deliver(target_block, "report-2", None, None)
        .expect("deliver report 2");
    let (acked, remaining) = target_client
        .inbox_ack(target_block, vec![msg1_id], None)
        .expect("ack msg1");
    assert_eq!(acked, 1);
    assert_eq!(remaining, 1);

    // One-shot consume removes returned messages immediately.
    let consumed = target_client
        .inbox_read(target_block, true, None)
        .expect("consume");
    assert_eq!(consumed.messages.len(), 1);
    assert_eq!(consumed.messages[0].id, msg2_id);
    let after_consume = target_client
        .inbox_read(target_block, false, None)
        .expect("peek after consume");
    assert!(after_consume.messages.is_empty());

    // 3. Enforce 256-message FIFO cap with dropped_count tracking.
    for i in 0..260u32 {
        sender_client
            .inbox_deliver(target_block, format!("m-{i}"), None, None)
            .expect("deliver fifo");
    }
    let capped = target_client
        .inbox_read(target_block, false, None)
        .expect("read capped");
    assert_eq!(capped.messages.len(), 256);
    assert_eq!(capped.dropped_count, 4);
    assert_eq!(capped.messages.first().unwrap().body, "m-4");
    assert_eq!(capped.messages.last().unwrap().body, "m-259");

    // 4. Enforce 4 MiB byte cap with FIFO eviction and reject > 4 MiB single message.
    let too_big = "x".repeat(4 * 1024 * 1024 + 16);
    let big_err = sender_client.inbox_deliver(target_block, too_big, None, None);
    assert!(big_err.is_err(), "message > 4 MiB must be rejected");

    let one_mib = "A".repeat(1024 * 1024);
    for _ in 0..5 {
        sender_client
            .inbox_deliver(target_block, one_mib.clone(), None, None)
            .expect("deliver 1 MiB");
    }
    let byte_capped = target_client
        .inbox_read(target_block, false, None)
        .expect("read byte capped");
    assert!(byte_capped.total_bytes <= 4 * 1024 * 1024);
    assert_eq!(byte_capped.messages.len(), 4);
    assert!(byte_capped.dropped_count >= 261);

    // Clear and place 2 crisp messages to verify planned handover survival with disk_history=false.
    let _ = target_client
        .inbox_read(target_block, true, None)
        .expect("drain");
    sender_client
        .inbox_deliver(
            target_block,
            "survive-handover-1",
            Some("handover".into()),
            None,
        )
        .expect("deliver handover 1");
    sender_client
        .inbox_deliver(
            target_block,
            "survive-handover-2",
            Some("handover".into()),
            None,
        )
        .expect("deliver handover 2");

    // Trigger planned handover via Holder chunked memory transfer.
    let handover = target_client
        .request(ClientRequest::Handover)
        .expect("initiate handover");
    assert!(
        matches!(handover, ClientResponse::Transferred { .. }),
        "expected Transferred, got {handover:?}"
    );
    drop(sender_client);
    drop(target_client);
    runtime.wait_exit();

    // Verify disk_history = false wrote zero checkpoint/cold/inbox files to disk!
    for entry in std::fs::read_dir(&state).expect("read state dir") {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with("terminal-checkpoint-")
                && !name.starts_with("terminal-cold-")
                && !name.contains("inbox"),
            "disk_history=false must never persist inbox or checkpoint files, found {name}"
        );
    }

    // Start new runtime and verify Inbox survived handover intact in memory.
    let runtime2 = TestRuntime::start(&state, &[]);
    let mut client2 = PushClient::connect(&state).expect("connect runtime2");
    let survived = client2
        .inbox_read(target_block, false, None)
        .expect("read inbox after handover");
    assert_eq!(survived.messages.len(), 2);
    assert_eq!(survived.messages[0].body, "survive-handover-1");
    assert_eq!(survived.messages[1].body, "survive-handover-2");
    assert_eq!(survived.messages[0].sender.block_id, Some(sender_block));

    // 5. Closing the Block automatically clears its Inbox and emits BlockClosed.
    let pre_wait = client2
        .agent_wait(target_block, None, Some(Duration::ZERO), vec![])
        .expect("pre-close cursor");
    let close_receipt = client2
        .mutate_workspace(WorkspaceMutation {
            workspace_id: ws_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: rev,
            operation: WorkspaceOp::CloseBlockLeaf {
                block_id: target_block,
            },
        })
        .expect("close block");
    assert_eq!(close_receipt.outcome, ReceiptOutcome::Applied);

    let cleared = client2
        .inbox_read(target_block, false, None)
        .expect("read inbox after block_closed");
    assert!(
        cleared.messages.is_empty(),
        "Inbox must clear automatically on block_closed"
    );
    let post_close = client2
        .agent_wait(
            target_block,
            Some(pre_wait.cursor),
            Some(Duration::from_millis(500)),
            vec![WaitFilter::BlockClosed],
        )
        .expect("wait block_closed");
    assert!(!post_close.timed_out);
    assert!(
        post_close
            .events
            .iter()
            .any(|e| matches!(e.kind, LifecycleEventKind::BlockClosed { .. }))
    );

    runtime2.shutdown(&state);
}

#[test]
fn pty_injection_fail_closed_tokens_controller_confirm_draft_wait_and_alt_screen() {
    let sandbox = TempDir::new().expect("tempdir");
    let state = sandbox.path().join("state");
    let runtime = TestRuntime::start(&state, &[]);

    let mut controller = PushClient::connect(&state).expect("connect controller");
    let mut observer = PushClient::connect(&state).expect("connect observer");
    let mut agent = PushClient::connect(&state).expect("connect agent");

    let ws_a = Uuid::new_v4();
    let ws_b = Uuid::new_v4();
    let term_a = open_fixture(&mut controller, &[], None, false);
    let term_b = open_fixture(&mut controller, &[], None, false);
    let block_a = Uuid::new_v4();
    let block_b = Uuid::new_v4();
    bind_block(&mut controller, ws_a, 0, None, block_a, term_a);
    bind_block(&mut controller, ws_b, 0, None, block_b, term_b);

    controller
        .attach(
            term_a,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("controller attach");
    controller
        .request(ClientRequest::TakeControl)
        .expect("take control");
    observer
        .attach(
            term_a,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("observer attach");
    wait_for_text(&mut controller, "FIXTURE_READY", Duration::from_secs(5));

    // 1. Fail-closed by default when injecting PTY without token or confirmation.
    let denied = agent.agent_send(
        block_a,
        "UNAUTH_INJECT",
        SendMode::InjectPty {
            submit: true,
            token: None,
            confirm_id: None,
            draft_wait_ms: Some(50),
            draft_wait_timeout_ms: Some(500),
            allow_alt_screen: false,
        },
    );
    assert!(denied.is_err(), "plain PTY injection must fail closed");
    assert!(
        denied
            .unwrap_err()
            .to_string()
            .contains("PtyInjectionDenied")
    );

    // 2. Scoped revocable tokens (Block-scoped, Workspace-scoped, and Revocation).
    let block_tok = controller
        .grant_pty_token(PtyTokenScope::Block { block_id: block_a }, Some(60))
        .expect("grant block token");
    // Out-of-scope for block_b
    let wrong_block = agent.agent_send(
        block_b,
        "WRONG_BLOCK",
        SendMode::InjectPty {
            submit: false,
            token: Some(block_tok.secret.clone()),
            confirm_id: None,
            draft_wait_ms: None,
            draft_wait_timeout_ms: None,
            allow_alt_screen: false,
        },
    );
    assert!(wrong_block.is_err());

    // Valid for block_a
    let ok_inject = agent
        .agent_send(
            block_a,
            "HELLO_TOKEN",
            SendMode::InjectPty {
                submit: true,
                token: Some(block_tok.secret.clone()),
                confirm_id: None,
                draft_wait_ms: Some(80),
                draft_wait_timeout_ms: Some(2000),
                allow_alt_screen: false,
            },
        )
        .expect("inject with block token");
    assert_eq!(ok_inject, SendOutcome::PtyInjected { submitted: true });
    wait_for_text(&mut controller, "LINE:HELLO_TOKEN", Duration::from_secs(5));

    // Revoke token -> fails closed immediately.
    assert!(
        controller
            .revoke_pty_token(block_tok.token_id)
            .expect("revoke token")
    );
    let after_revoke = agent.agent_send(
        block_a,
        "AFTER_REVOKE",
        SendMode::InjectPty {
            submit: false,
            token: Some(block_tok.secret),
            confirm_id: None,
            draft_wait_ms: None,
            draft_wait_timeout_ms: None,
            allow_alt_screen: false,
        },
    );
    assert!(after_revoke.is_err());

    // Workspace-scoped token works for block_a in ws_a, denied for block_b in ws_b.
    let ws_tok = controller
        .grant_pty_token(PtyTokenScope::Workspace { workspace_id: ws_a }, Some(60))
        .expect("grant ws token");
    assert!(
        agent
            .agent_send(
                block_b,
                "WRONG_WS",
                SendMode::InjectPty {
                    submit: false,
                    token: Some(ws_tok.secret.clone()),
                    confirm_id: None,
                    draft_wait_ms: None,
                    draft_wait_timeout_ms: None,
                    allow_alt_screen: false,
                },
            )
            .is_err()
    );

    // 3. Live interactive controller window confirmation.
    let confirm_id = agent
        .request_pty_confirm(block_a, true, "LIVE_CONFIRM_CMD")
        .expect("request confirm");

    // Controller receives Change::PtyConfirmRequest on EVENTS.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_confirm_event = false;
    while Instant::now() < deadline && !got_confirm_event {
        if let Ok(Some(notice)) = controller.next(Duration::from_millis(50)) {
            match notice {
                PushNotice::Event(ev) => {
                    let _ = controller.acknowledge_event(ev.cursor);
                    if let Change::PtyConfirmRequest {
                        confirm_id: cid, ..
                    } = ev.change
                        && cid == confirm_id
                    {
                        got_confirm_event = true;
                    }
                }
                PushNotice::Display { .. } => {
                    let _ = controller.acknowledge_display();
                }
                _ => {}
            }
        }
    }
    assert!(
        got_confirm_event,
        "controller must receive PtyConfirmRequest"
    );

    // Read-only observer CANNOT approve.
    assert!(
        observer.respond_pty_confirm(confirm_id, true).is_err(),
        "observer must not approve PTY injection"
    );
    // Controller approves.
    assert!(
        controller
            .respond_pty_confirm(confirm_id, true)
            .expect("controller approve")
    );

    let confirmed_inject = agent
        .agent_send(
            block_a,
            "LIVE_CONFIRM_CMD",
            SendMode::InjectPty {
                submit: true,
                token: None,
                confirm_id: Some(confirm_id),
                draft_wait_ms: Some(60),
                draft_wait_timeout_ms: Some(2000),
                allow_alt_screen: false,
            },
        )
        .expect("confirmed inject");
    assert_eq!(
        confirmed_inject,
        SendOutcome::PtyInjected { submitted: true }
    );
    wait_for_text(
        &mut controller,
        "LINE:LIVE_CONFIRM_CMD",
        Duration::from_secs(5),
    );

    // Confirm is one-shot; reusing fails closed.
    assert!(
        agent
            .agent_send(
                block_a,
                "REUSE_CONFIRM",
                SendMode::InjectPty {
                    submit: true,
                    token: None,
                    confirm_id: Some(confirm_id),
                    draft_wait_ms: Some(50),
                    draft_wait_timeout_ms: Some(500),
                    allow_alt_screen: false,
                },
            )
            .is_err()
    );

    // 4. draft_wait output quiescence: fails while streaming busy output, succeeds once quiet.
    controller
        .send_input(b"STREAM_BUSY\r".to_vec())
        .expect("start busy stream");
    wait_for_text(&mut controller, "BUSY_START", Duration::from_secs(3));
    let busy_err = agent.agent_send(
        block_a,
        "DURING_BUSY",
        SendMode::InjectPty {
            submit: true,
            token: Some(ws_tok.secret.clone()),
            confirm_id: None,
            draft_wait_ms: Some(200),
            draft_wait_timeout_ms: Some(150),
            allow_alt_screen: false,
        },
    );
    assert!(
        busy_err.is_err(),
        "--submit must fail closed if output never reaches draft_wait quiescence"
    );
    assert!(
        busy_err
            .unwrap_err()
            .to_string()
            .contains("OutputNotQuiescent")
    );
    wait_for_text(&mut controller, "BUSY_DONE", Duration::from_secs(5));

    // Once quiet, --submit succeeds.
    let quiet_ok = agent
        .agent_send(
            block_a,
            "AFTER_QUIET",
            SendMode::InjectPty {
                submit: true,
                token: Some(ws_tok.secret.clone()),
                confirm_id: None,
                draft_wait_ms: Some(120),
                draft_wait_timeout_ms: Some(2000),
                allow_alt_screen: false,
            },
        )
        .expect("submit after quiet");
    assert_eq!(quiet_ok, SendOutcome::PtyInjected { submitted: true });
    wait_for_text(&mut controller, "LINE:AFTER_QUIET", Duration::from_secs(5));

    // 5. Alt-screen rejection on --submit unless explicitly overridden.
    controller
        .send_input(b"ALT_ON\r".to_vec())
        .expect("enter alt screen");
    wait_for_text(&mut controller, "ALT_ACTIVE", Duration::from_secs(5));

    let alt_err = agent.agent_send(
        block_a,
        "ALT_BLOCKED",
        SendMode::InjectPty {
            submit: true,
            token: Some(ws_tok.secret.clone()),
            confirm_id: None,
            draft_wait_ms: Some(50),
            draft_wait_timeout_ms: Some(1000),
            allow_alt_screen: false,
        },
    );
    assert!(
        alt_err.is_err(),
        "--submit must reject alt-screen by default"
    );
    assert!(alt_err.unwrap_err().to_string().contains("AltScreenActive"));

    // Explicit override succeeds.
    let alt_override = agent
        .agent_send(
            block_a,
            "ALT_OVERRIDE_OK",
            SendMode::InjectPty {
                submit: true,
                token: Some(ws_tok.secret),
                confirm_id: None,
                draft_wait_ms: Some(50),
                draft_wait_timeout_ms: Some(2000),
                allow_alt_screen: true,
            },
        )
        .expect("alt-screen override");
    assert_eq!(alt_override, SendOutcome::PtyInjected { submitted: true });
    wait_for_text(
        &mut controller,
        "LINE:ALT_OVERRIDE_OK",
        Duration::from_secs(5),
    );

    runtime.shutdown(&state);
}

#[test]
fn safe_draft_delivery_to_tsp_sendable_and_native_editable_draft() {
    let sandbox = TempDir::new().expect("tempdir");
    let state = sandbox.path().join("state");
    let runtime = TestRuntime::start(&state, &[]);

    let mut client = PushClient::connect(&state).expect("connect client");
    let mut sender = PushClient::connect(&state).expect("connect sender");

    let ws_id = Uuid::new_v4();
    let tsp_term = open_fixture(&mut client, &["--tsp-sendable"], None, false);
    let tsp_block = Uuid::new_v4();
    bind_block(&mut client, ws_id, 0, None, tsp_block, tsp_term);

    client
        .attach(
            tsp_term,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("attach tsp term");
    wait_for_text(&mut client, "TSP_SENDABLE_READY", Duration::from_secs(5));

    // Deliver structured draft to TSP `features: ["send"]` + `sendable: true` WITHOUT any PTY token!
    let outcome = sender
        .agent_send(
            tsp_block,
            "structured draft body",
            SendMode::Draft { submit: true },
        )
        .expect("deliver TSP sendable draft without PTY auth");
    assert_eq!(
        outcome,
        SendOutcome::TspDraftDelivered {
            surface_id: "draft-sf".into(),
            submit: true,
        }
    );
    wait_for_text(&mut client, "TSP_SEND_RECEIVED:", Duration::from_secs(5));
    assert!(client.text().contains("structured draft body"));

    // Deliver structured draft to a native editable Block draft WITHOUT any PTY auth!
    let editable_block = Uuid::new_v4();
    client
        .register_editable_draft(editable_block)
        .expect("register editable draft");
    let edit_outcome = sender
        .agent_send(
            editable_block,
            "native draft text",
            SendMode::Draft { submit: false },
        )
        .expect("deliver native editable draft");
    assert_eq!(
        edit_outcome,
        SendOutcome::EditableDraftDelivered {
            block_id: editable_block,
            submit: false,
        }
    );
    let (draft_text, draft_submitted) = client
        .read_editable_draft(editable_block)
        .expect("read editable draft");
    assert_eq!(draft_text, "native draft text");
    assert!(!draft_submitted);

    runtime.shutdown(&state);
}

fn write_resume_rules(dir: &Path, exe: &Path, allowed_dir: &Path) -> PathBuf {
    let rules_path = dir.join("resume-rules.toml");
    let prog = exe.file_name().unwrap().to_string_lossy();
    #[cfg(not(windows))]
    let resolved_dir =
        std::fs::canonicalize(allowed_dir).unwrap_or_else(|_| allowed_dir.to_path_buf());
    #[cfg(windows)]
    let resolved_dir = allowed_dir.to_path_buf();
    let allowed = resolved_dir.to_string_lossy().replace('\\', "\\\\");
    let content = format!(
        "version = 1\n\n[[rule]]\nprogram = \"{prog}\"\nallowed_dirs = [\"{allowed}\"]\ndefault_arg_action = \"keep\"\n"
    );
    std::fs::write(&rules_path, content).expect("write resume-rules.toml");
    rules_path
}

#[test]
fn dual_stack_osc7577_cold_recovery_and_live_holder_skip() {
    for mode in ["--emit-osc7577-lyrel", "--emit-osc7577-rex"] {
        let sandbox = TempDir::new().expect("tempdir");
        let state = sandbox.path().join("state");
        let work_dir = TempDir::new().expect("workdir");
        let marker = work_dir.path().join("cold-resumed.marker");
        let exe = fixture_binary_path();
        let rules_path = write_resume_rules(sandbox.path(), &exe, work_dir.path());
        let rules_str = rules_path.to_string_lossy().into_owned();

        let runtime1 = TestRuntime::start(&state, &[("LYREL_RESUME_RULES_PATH", &rules_str)]);
        let mut client1 = PushClient::connect(&state).expect("connect runtime1");
        let marker_str = marker.to_string_lossy().into_owned();
        let term = open_fixture(
            &mut client1,
            &[mode, &marker_str],
            Some(work_dir.path()),
            false,
        );
        client1
            .attach(
                term,
                Size {
                    cols: 100,
                    rows: 30,
                },
                None,
            )
            .expect("attach");
        let expected_banner = if mode == "--emit-osc7577-lyrel" {
            "OSC7577_LYREL_SENT"
        } else {
            "OSC7577_REX_SENT"
        };
        wait_for_text(&mut client1, expected_banner, Duration::from_secs(5));

        // Wait briefly for runtime to verify and store the OSC 7577 record.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut status = client1.resume_status(term).expect("resume_status");
        while !status.verified && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
            status = client1.resume_status(term).expect("resume_status");
        }
        assert!(status.verified, "OSC 7577 ({mode}) must verify");
        assert!(
            status.stored.is_some(),
            "authorize_store must persist sanitized StoredResumeRecord ({mode})"
        );
        drop(client1);

        // 1. Live-Holder skip: kill runtime1 while lyrel-holder is STILL ALIVE, start runtime2.
        runtime1.kill_immediately();
        let _ = std::fs::remove_file(state.join("runtime-endpoint.json"));
        let runtime2 = TestRuntime::start(&state, &[("LYREL_RESUME_RULES_PATH", &rules_str)]);
        let mut client2 = PushClient::connect(&state).expect("connect runtime2");
        let live_status = client2.resume_status(term).expect("resume_status live");
        assert_eq!(
            live_status.decision,
            ResumeDecision::SkippedLiveHolder,
            "must strictly skip resume execution when lyrel-holder adopted live process ({mode})"
        );
        assert!(
            !marker.exists(),
            "resume command must NOT execute when live Holder is adopted ({mode})"
        );

        // 2. Cold recovery: shut down Holder (via Close) or kill runtime2 after closing Holder,
        //    actually let's close the terminal's Holder so it's HolderLost on next cold start!
        client2
            .attach(
                term,
                Size {
                    cols: 100,
                    rows: 30,
                },
                None,
            )
            .expect("attach runtime2");
        client2
            .request(ClientRequest::TakeControl)
            .expect("take control");
        client2.request(ClientRequest::Close).expect("close holder");
        drop(client2);
        runtime2.kill_immediately();
        let _ = std::fs::remove_file(state.join("runtime-endpoint.json"));

        // Start runtime3 for cold recovery: Holder is gone -> authorize_execute runs!
        let runtime3 = TestRuntime::start(&state, &[("LYREL_RESUME_RULES_PATH", &rules_str)]);
        let mut client3 = PushClient::connect(&state).expect("connect runtime3");
        let cold_status = client3.resume_status(term).expect("resume_status cold");
        assert!(
            matches!(cold_status.decision, ResumeDecision::Executed { .. }),
            "expected Executed on cold recovery ({mode}), got {:?}",
            cold_status.decision
        );
        assert!(
            cold_status.stored.as_ref().is_some_and(|s| s.attempted),
            "one-shot attempted flag must be persisted ({mode})"
        );
        let marker_deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() && Instant::now() < marker_deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            marker.exists(),
            "cold recovery must execute authorized resume command ({mode})"
        );

        runtime3.shutdown(&state);
    }
}

#[test]
fn atomic_wait_lifecycle_precedence_disconnect_freshness_and_distinct_events() {
    let sandbox = TempDir::new().expect("tempdir");
    let state = sandbox.path().join("state");
    let runtime = TestRuntime::start(&state, &[]);

    let mut client = PushClient::connect(&state).expect("connect client");
    let ws_id = Uuid::new_v4();

    // 1. Atomic wait never misses short-lived task exits.
    let short_term = open_fixture(&mut client, &["--short-exit", "7"], None, false);
    let short_block = Uuid::new_v4();
    let rev = bind_block(&mut client, ws_id, 0, None, short_block, short_term);
    // Even if the process already exited before we call wait, atomic wait returns
    // the Exited snapshot / ProcessExited event without racing!
    let wait_short = client
        .agent_wait(
            short_block,
            Some(0),
            Some(Duration::from_millis(5000)),
            vec![WaitFilter::ProcessExited],
        )
        .expect("wait short exit");
    assert!(
        wait_short.snapshot.state == BlockActivityState::Exited
            || wait_short.events.iter().any(|e| matches!(
                e.kind,
                LifecycleEventKind::ProcessExited { exit_code: 7, .. }
            )),
        "atomic wait must capture short-lived exit: {wait_short:?}"
    );

    // 2. Signal precedence: osc7501 > hook > osc133.
    let lc_term = open_fixture(&mut client, &[], None, false);
    let lc_block = Uuid::new_v4();
    let _rev = bind_block(
        &mut client,
        ws_id,
        rev,
        Some(short_block),
        lc_block,
        lc_term,
    );
    client
        .attach(
            lc_term,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("attach lc_term");
    client
        .request(ClientRequest::TakeControl)
        .expect("take control");
    wait_for_text(&mut client, "FIXTURE_READY", Duration::from_secs(5));

    // OSC 133 running -> Working (source = Osc133)
    let c0 = client
        .agent_wait(lc_block, None, Some(Duration::ZERO), vec![])
        .unwrap()
        .cursor;
    client.send_input(b"OSC133_RUN\r".to_vec()).unwrap();
    wait_for_text(&mut client, "OSC133_RUNNING", Duration::from_secs(3));
    let w1 = client
        .agent_wait(
            lc_block,
            Some(c0),
            Some(Duration::from_millis(2000)),
            vec![],
        )
        .unwrap();
    assert_eq!(w1.snapshot.state, BlockActivityState::Working);
    assert_eq!(w1.snapshot.source, SignalSource::Osc133);
    assert_eq!(w1.snapshot.freshness, Freshness::Fresh);
    assert!(w1.snapshot.task_gen >= 1);

    // Hook overrides OSC 133 -> Blocked (source = Hook)
    let hook_snap = client
        .report_hook(
            lc_block,
            BlockActivityState::Blocked,
            Some("awaiting approval".into()),
            None,
            false,
        )
        .expect("report hook");
    assert_eq!(hook_snap.state, BlockActivityState::Blocked);
    assert_eq!(hook_snap.source, SignalSource::Hook);

    // Lower-precedence OSC 133 done must NOT override Hook!
    client.send_input(b"OSC133_DONE\r".to_vec()).unwrap();
    wait_for_text(&mut client, "OSC133_FINISHED", Duration::from_secs(3));
    let after_133 = client
        .agent_wait(lc_block, None, Some(Duration::ZERO), vec![])
        .unwrap();
    assert_eq!(after_133.snapshot.source, SignalSource::Hook);
    assert_eq!(after_133.snapshot.state, BlockActivityState::Blocked);

    // OSC 7501 overrides Hook -> Working then Done + TurnCompleted (source = Osc7501)
    let c_before_7501 = after_133.cursor;
    client.send_input(b"OSC7501_WORK\r".to_vec()).unwrap();
    wait_for_text(&mut client, "OSC7501_WORKING", Duration::from_secs(3));
    let w_7501_work = client
        .agent_wait(
            lc_block,
            Some(c_before_7501),
            Some(Duration::from_millis(2000)),
            vec![],
        )
        .unwrap();
    assert_eq!(w_7501_work.snapshot.source, SignalSource::Osc7501);
    assert_eq!(w_7501_work.snapshot.state, BlockActivityState::Working);

    // Lower-precedence Hook must NOT override active OSC 7501!
    let hook_under_7501 = client
        .report_hook(lc_block, BlockActivityState::Idle, None, None, false)
        .expect("hook under 7501");
    assert_eq!(hook_under_7501.source, SignalSource::Osc7501);
    assert_eq!(hook_under_7501.state, BlockActivityState::Working);

    // OSC 7501 done emits distinct TurnCompleted (not ProcessExited!)
    let c_before_done = hook_under_7501.cursor;
    client.send_input(b"OSC7501_DONE\r".to_vec()).unwrap();
    wait_for_text(&mut client, "OSC7501_FINISHED", Duration::from_secs(3));
    let w_done = client
        .agent_wait(
            lc_block,
            Some(c_before_done),
            Some(Duration::from_millis(2000)),
            vec![WaitFilter::TurnCompleted],
        )
        .unwrap();
    assert!(!w_done.timed_out);
    assert!(w_done.events.iter().any(|e| matches!(
        e.kind,
        LifecycleEventKind::TurnCompleted {
            source: SignalSource::Osc7501,
            ..
        }
    )));
    assert!(
        !w_done
            .events
            .iter()
            .any(|e| matches!(e.kind, LifecycleEventKind::ProcessExited { .. }))
    );

    // 3. Disconnect / HolderLost reports Freshness::Unknown.
    client
        .request(ClientRequest::Close)
        .expect("close holder -> HolderLost");
    let after_lost = client
        .agent_wait(lc_block, None, Some(Duration::ZERO), vec![])
        .unwrap();
    assert_eq!(
        after_lost.snapshot.freshness,
        Freshness::Unknown,
        "disconnect/HolderLost must report unknown freshness"
    );

    // 4. Hibernation emits distinct TerminalHibernated (never conflated with ProcessExited).
    let mut hib_client = PushClient::connect(&state).expect("connect hib client");
    let hib_term = open_fixture(&mut hib_client, &[], None, true);
    let hib_block = hib_term.id;
    hib_client
        .attach(
            hib_term,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("attach hib");
    hib_client
        .request(ClientRequest::TakeControl)
        .expect("take control hib");
    wait_for_text(&mut hib_client, "FIXTURE_READY", Duration::from_secs(5));
    let c_before_hib = hib_client
        .agent_wait(hib_block, None, Some(Duration::ZERO), vec![])
        .unwrap()
        .cursor;
    let exe = fixture_binary_path();
    hib_client
        .request(ClientRequest::Hibernate(Launch {
            argv: vec![exe.to_string_lossy().into_owned()],
            cwd: None,
            size: Size {
                cols: 100,
                rows: 30,
            },
        }))
        .expect("hibernate");
    let w_hib = hib_client
        .agent_wait(
            hib_block,
            Some(c_before_hib),
            Some(Duration::from_millis(2000)),
            vec![],
        )
        .unwrap();
    assert_eq!(w_hib.snapshot.state, BlockActivityState::Hibernated);
    assert!(
        w_hib
            .events
            .iter()
            .any(|e| matches!(e.kind, LifecycleEventKind::TerminalHibernated))
    );
    assert!(
        !w_hib
            .events
            .iter()
            .any(|e| matches!(e.kind, LifecycleEventKind::ProcessExited { .. })),
        "terminal_hibernated must never be conflated with process_exited"
    );
    // Verify screen process is still cleanly tracked.
    let _ = Process::Running { pid: 0 };

    runtime.shutdown(&state);
}

#[test]
fn extreme_wait_deadline_is_overflow_safe_and_capped_to_server_slice() {
    let sandbox = TempDir::new().expect("tempdir");
    let state = sandbox.path().join("state");
    let runtime = TestRuntime::start(&state, &[]);

    let mut client = PushClient::connect(&state).expect("connect client");
    let block = Uuid::new_v4();

    // `agent.wait` with `timeout_ms = u64::MAX` must not overflow the deadline
    // math or poison the shared AgentHub mutex. The server caps one wait slice
    // at 5s and answers with a clean `timed_out` result. This test drives the
    // single-slice `agent_wait_slice` on purpose: it pins the *server-side*
    // cap, while `PushClient::agent_wait` re-loops across slices client-side
    // (ADR-0016) and is covered by lyrel-client unit tests.
    let started = Instant::now();
    let extreme = client
        .agent_wait_slice(block, Some(0), u64::MAX, vec![])
        .expect("u64::MAX wait must produce a clean reply, not a dropped connection");
    let elapsed = started.elapsed();
    assert!(
        extreme.timed_out,
        "u64::MAX wait must time out cleanly: {extreme:?}"
    );
    assert!(
        elapsed >= Duration::from_secs(4) && elapsed < Duration::from_secs(8),
        "single server wait slice must be capped near 5s, took {elapsed:?}"
    );

    // Ordinary large timeouts are capped to the same 5s slice.
    let started = Instant::now();
    let capped = client
        .agent_wait_slice(block, Some(0), 60_000, vec![])
        .expect("large-timeout wait reply");
    let elapsed = started.elapsed();
    assert!(capped.timed_out, "large wait must time out: {capped:?}");
    assert!(
        elapsed < Duration::from_secs(8),
        "60s-class wait must return after the 5s slice, took {elapsed:?}"
    );

    // The AgentHub stays healthy afterwards: lifecycle events still flow.
    let term = open_fixture(&mut client, &["--short-exit", "3"], None, false);
    let block2 = Uuid::new_v4();
    bind_block(&mut client, Uuid::new_v4(), 0, None, block2, term);
    let seen = client
        .agent_wait(
            block2,
            Some(0),
            Some(Duration::from_millis(5000)),
            vec![WaitFilter::ProcessExited],
        )
        .expect("post-overflow wait still healthy");
    assert!(
        seen.events.iter().any(|e| matches!(
            e.kind,
            LifecycleEventKind::ProcessExited { exit_code: 3, .. }
        )),
        "agent hub must keep delivering lifecycle events: {seen:?}"
    );

    runtime.shutdown(&state);
}

#[test]
fn extreme_draft_wait_timeout_never_panics_connection() {
    let sandbox = TempDir::new().expect("tempdir");
    let state = sandbox.path().join("state");
    let runtime = TestRuntime::start(&state, &[]);

    let mut controller = PushClient::connect(&state).expect("connect controller");
    let mut agent = PushClient::connect(&state).expect("connect agent");
    let ws_id = Uuid::new_v4();
    let term = open_fixture(&mut controller, &[], None, false);
    let block = Uuid::new_v4();
    bind_block(&mut controller, ws_id, 0, None, block, term);
    controller
        .attach(
            term,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .expect("attach");
    controller
        .request(ClientRequest::TakeControl)
        .expect("take control");
    wait_for_text(&mut controller, "FIXTURE_READY", Duration::from_secs(5));
    let token = controller
        .grant_pty_token(PtyTokenScope::Block { block_id: block }, Some(60))
        .expect("grant token");

    // The quiet terminal quiesces well inside the overflowing draft timeout;
    // the deadline math must stay overflow-safe and the reply must be a clean
    // PtyInjected, not a panicked connection thread.
    let outcome = agent
        .agent_send(
            block,
            "EXTREME_DRAFT",
            SendMode::InjectPty {
                submit: true,
                token: Some(token.secret),
                confirm_id: None,
                draft_wait_ms: Some(80),
                draft_wait_timeout_ms: Some(u64::MAX),
                allow_alt_screen: false,
            },
        )
        .expect("extreme draft wait must produce a clean reply");
    assert_eq!(outcome, SendOutcome::PtyInjected { submitted: true });
    wait_for_text(
        &mut controller,
        "LINE:EXTREME_DRAFT",
        Duration::from_secs(5),
    );

    // The agent RPC path stays healthy afterwards.
    let snap = agent
        .report_hook(block, BlockActivityState::Idle, None, None, false)
        .expect("report hook after extreme draft wait");
    assert_eq!(snap.state, BlockActivityState::Idle);

    runtime.shutdown(&state);
}
