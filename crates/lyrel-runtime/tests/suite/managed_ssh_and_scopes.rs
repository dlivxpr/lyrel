//! Seam 1 integration tests for M3c #618:
//! 1. Four-way permission scope enforcement inside `lyrel-runtime` (monotonic restriction,
//!    default MCP scopes `read_status,deliver_inbox` rejecting `mutate_workspace` & `inject_pty`).
//! 2. Independent Next managed SSH bootstrap directly through `lyrel-runtime` (no legacy
//!    `lyrel-server` routing), verified over a real loopback `russh` SSH server.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{AgentListing, PushClient};
use lyrel_wire::agent::{BlockActivityState, PtyTokenScope, SendMode};
use lyrel_wire::methods::PermissionScope;
use lyrel_wire::terminal::{ClientRequest, Launch, Size};
use lyrel_wire::workspace::{Axis, Block, UnknownBlock, WorkspaceMutation, WorkspaceOp};
use tempfile::TempDir;
use uuid::Uuid;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path) -> Self {
        crate::ensure_sibling_binaries();
        let mut child = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn lyrel-runtime");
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
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn runtime_enforces_four_way_permission_scopes_monotonically() {
    let dir = TempDir::new().unwrap();
    let state = dir.path().join("state");
    let _rt = TestRuntime::start(&state);

    let ws_id = Uuid::new_v4();
    let block_id = Uuid::new_v4();

    // Privileged setup client creates a workspace block and records an agent hook.
    let mut admin = PushClient::connect(&state).unwrap();
    admin
        .mutate_workspace(WorkspaceMutation {
            workspace_id: ws_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_id,
                block: Block::Unknown(UnknownBlock {
                    kind: "test.agent".into(),
                    raw_payload: "{}".into(),
                }),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    admin
        .report_hook(
            block_id,
            BlockActivityState::Working,
            Some("busy".into()),
            None,
            false,
        )
        .unwrap();

    // Restricted client mimics default `lyrel mcp` scopes: read_status + deliver_inbox.
    let mut client = PushClient::connect(&state).unwrap();
    let granted = client
        .restrict_scopes(&[PermissionScope::ReadStatus, PermissionScope::DeliverInbox])
        .unwrap();
    assert_eq!(granted.len(), 2);
    assert!(granted.contains(&PermissionScope::ReadStatus));
    assert!(granted.contains(&PermissionScope::DeliverInbox));

    // Attempting to escalate scopes back up must be ignored (monotonic narrowing).
    let still_narrow = client
        .restrict_scopes(&[
            PermissionScope::ReadStatus,
            PermissionScope::DeliverInbox,
            PermissionScope::MutateWorkspace,
            PermissionScope::InjectPty,
        ])
        .unwrap();
    assert_eq!(still_narrow.len(), 2);
    assert!(!still_narrow.contains(&PermissionScope::MutateWorkspace));
    assert!(!still_narrow.contains(&PermissionScope::InjectPty));

    // Allowed: read_status & deliver_inbox operations succeed.
    let catalog = client.api_list().unwrap();
    assert!(catalog.methods.iter().any(|m| m.name == "agent.list"));
    let agents = client.list_agents(AgentListing::Active).unwrap();
    assert!(agents.iter().any(|snap| snap.block_id == block_id));
    let (msg_id, _, _) = client
        .inbox_deliver(block_id, "status report", Some("report".into()), None)
        .unwrap();
    assert_eq!(msg_id, 1);
    let inbox = client.inbox_read(block_id, false, None).unwrap();
    assert_eq!(inbox.messages.len(), 1);

    // Rejected: mutate_workspace operations fail with PermissionDenied.
    let mutate_err = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id: ws_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 1,
            operation: WorkspaceOp::CloseBlockLeaf { block_id },
        })
        .unwrap_err();
    assert!(
        mutate_err.to_string().contains("PermissionDenied"),
        "expected PermissionDenied for mutate_workspace, got: {mutate_err:#}"
    );

    let open_err = client
        .request(ClientRequest::Open(Launch {
            argv: vec!["echo".into(), "hi".into()],
            cwd: None,
            size: Size { cols: 80, rows: 24 },
        }))
        .unwrap_err();
    assert!(
        open_err.to_string().contains("PermissionDenied"),
        "expected PermissionDenied for terminal.open, got: {open_err:#}"
    );

    // Rejected: inject_pty operations fail with PermissionDenied.
    let grant_err = client
        .grant_pty_token(PtyTokenScope::Block { block_id }, Some(60))
        .unwrap_err();
    assert!(
        grant_err.to_string().contains("PermissionDenied"),
        "expected PermissionDenied for grant_pty_token, got: {grant_err:#}"
    );

    let inject_err = client
        .agent_send(
            block_id,
            "echo pwned",
            SendMode::InjectPty {
                submit: true,
                token: None,
                confirm_id: None,
                draft_wait_ms: None,
                draft_wait_timeout_ms: None,
                allow_alt_screen: false,
            },
        )
        .unwrap_err();
    assert!(
        inject_err.to_string().contains("PermissionDenied"),
        "expected PermissionDenied for agent.send InjectPty, got: {inject_err:#}"
    );

    let _ = admin.request(ClientRequest::Shutdown);
}

#[test]
fn independent_managed_ssh_bootstrap_starts_remote_runtime_without_legacy_server() {
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use lyrel_wire::terminal::{ManagedSsh, SshHost};
    use russh::keys::{Algorithm, PrivateKey, PublicKeyBase64};
    use russh::server::{self, Auth, ChannelOpenHandle, Handler, Msg, Server, Session};
    use russh::{Channel, ChannelId};

    let dir = TempDir::new().unwrap();
    let remote_state = dir.path().join("remote-next-state");
    let runtime_bin = Path::new(env!("CARGO_BIN_EXE_lyrel-runtime")).to_path_buf();

    // Generate ephemeral Ed25519 host key + client key and write pinned known_hosts + identity.
    let mut host_seed = [0u8; 32];
    getrandom::fill(&mut host_seed).unwrap();
    let host_key = PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
        &host_seed,
    ));
    let mut client_seed = [0u8; 32];
    getrandom::fill(&mut client_seed).unwrap();
    let client_key = PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
        &client_seed,
    ));

    let identity_path = dir.path().join("id_ed25519");
    client_key
        .write_openssh_file(&identity_path, russh::keys::ssh_key::LineEnding::LF)
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&identity_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    let expected_client_pub = client_key.public_key().to_openssh().unwrap();

    #[derive(Clone)]
    struct LoopbackSshServer {
        expected_client_pub: String,
        spawned: Arc<Mutex<Vec<Child>>>,
    }

    struct LoopbackSshHandler {
        expected_client_pub: String,
        spawned: Arc<Mutex<Vec<Child>>>,
        channels: HashMap<ChannelId, Channel<Msg>>,
    }

    impl Server for LoopbackSshServer {
        type Handler = LoopbackSshHandler;
        fn new_client(&mut self, _peer_addr: Option<SocketAddr>) -> Self::Handler {
            LoopbackSshHandler {
                expected_client_pub: self.expected_client_pub.clone(),
                spawned: Arc::clone(&self.spawned),
                channels: HashMap::new(),
            }
        }
    }

    impl Handler for LoopbackSshHandler {
        type Error = anyhow::Error;

        async fn auth_publickey(
            &mut self,
            _user: &str,
            key: server::VerifiedPublicKey<'_>,
        ) -> Result<Auth, Self::Error> {
            let offered = key.public_key.to_openssh().unwrap_or_default();
            if offered == self.expected_client_pub {
                Ok(Auth::Accept)
            } else {
                Ok(Auth::Reject {
                    proceed_with_methods: None,
                    partial_success: false,
                })
            }
        }

        async fn channel_open_session(
            &mut self,
            channel: Channel<Msg>,
            reply: ChannelOpenHandle,
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            self.channels.insert(channel.id(), channel);
            reply.accept().await;
            Ok(())
        }

        async fn exec_request(
            &mut self,
            channel: ChannelId,
            data: &[u8],
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            let cmd_str = String::from_utf8_lossy(data).into_owned();
            session.channel_success(channel)?;
            let handle = session.handle();
            let spawned = Arc::clone(&self.spawned);
            tokio::spawn(async move {
                #[cfg(windows)]
                let output = tokio::task::spawn_blocking(move || {
                    Command::new("cmd.exe")
                        .args(["/C", &cmd_str])
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .output()
                })
                .await;
                #[cfg(not(windows))]
                let output = tokio::task::spawn_blocking(move || {
                    Command::new("/bin/sh")
                        .args(["-c", &cmd_str])
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .output()
                })
                .await;
                let _ = spawned;
                match output {
                    Ok(Ok(out)) => {
                        if !out.stdout.is_empty() {
                            let _ = handle.data(channel, out.stdout).await;
                        }
                        let code = out.status.code().unwrap_or(1) as u32;
                        let _ = handle.exit_status_request(channel, code).await;
                        let _ = handle.eof(channel).await;
                        let _ = handle.close(channel).await;
                    }
                    _ => {
                        let _ = handle.exit_status_request(channel, 1).await;
                        let _ = handle.close(channel).await;
                    }
                }
            });
            Ok(())
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            channel: Channel<Msg>,
            host_to_connect: &str,
            port_to_connect: u32,
            _originator_address: &str,
            _originator_port: u32,
            reply: ChannelOpenHandle,
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            let target = format!("{host_to_connect}:{port_to_connect}");
            match tokio::net::TcpStream::connect(&target).await {
                Ok(mut tcp) => {
                    reply.accept().await;
                    tokio::spawn(async move {
                        let mut ssh_stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut ssh_stream, &mut tcp).await;
                    });
                }
                Err(_) => {
                    reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
                }
            }
            Ok(())
        }
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let ssh_addr = listener.local_addr().unwrap();

    // Write pinned known_hosts for [127.0.0.1]:<port>
    let known_hosts_path = dir.path().join("known_hosts");
    let host_pub = host_key.public_key();
    let key_type = match host_pub.algorithm() {
        Algorithm::Ed25519 => "ssh-ed25519",
        other => panic!("unexpected host key algorithm {other:?}"),
    };
    let known_hosts_line = format!(
        "[127.0.0.1]:{} {} {}\n",
        ssh_addr.port(),
        key_type,
        host_pub.public_key_base64()
    );
    std::fs::write(&known_hosts_path, known_hosts_line).unwrap();

    let server_config = Arc::new(server::Config {
        keys: vec![host_key],
        ..Default::default()
    });
    let mut server = LoopbackSshServer {
        expected_client_pub,
        spawned: Arc::new(Mutex::new(Vec::new())),
    };
    let server_task = rt.spawn(async move {
        let _ = server.run_on_socket(server_config, &listener).await;
    });

    let spec = ManagedSsh {
        host: SshHost {
            host: "127.0.0.1".into(),
            port: ssh_addr.port(),
            user: "lyrel-test".into(),
            identity: identity_path,
            known_hosts: known_hosts_path,
            passphrase: None,
            password: None,
        },
        runtime: runtime_bin.to_string_lossy().into_owned(),
        state: remote_state.to_string_lossy().into_owned(),
    };

    // 1. Without bootstrap, connecting to an offline remote runtime must fail.
    assert!(
        PushClient::prefer_managed(&runtime_bin, &spec).is_err(),
        "prefer_managed without bootstrap should fail when remote runtime is offline"
    );

    // 2. With independent Next SSH bootstrap, lyrel-runtime starts the remote runtime
    //    directly over SSH (no legacy lyrel-server) and establishes a v3 PushClient session!
    let mut client = PushClient::prefer_managed_bootstrap(&runtime_bin, &spec, None)
        .expect("managed SSH bootstrap should succeed")
        .expect("managed SSH bootstrap should negotiate PushClient v3");
    assert_eq!(client.protocol_version(), lyrel_wire::push::VERSION);
    let catalog = client.api_list().unwrap();
    assert!(
        catalog
            .methods
            .iter()
            .any(|m| m.name == "workspace.split_block")
    );

    // 3. Verify workspace mutation + inbox work over the bootstrapped SSH tunnel.
    let ws_id = Uuid::new_v4();
    let block_id = Uuid::new_v4();
    client
        .mutate_workspace(WorkspaceMutation {
            workspace_id: ws_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_id,
                block: Block::Unknown(UnknownBlock {
                    kind: "remote.agent".into(),
                    raw_payload: "{}".into(),
                }),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    let (msg_id, _, _) = client
        .inbox_deliver(block_id, "hello over ssh", None, None)
        .unwrap();
    assert_eq!(msg_id, 1);

    // 4. A second connection reuses the already-bootstrapped remote runtime.
    let mut second = PushClient::prefer_managed_bootstrap(&runtime_bin, &spec, None)
        .unwrap()
        .unwrap();
    let snap = second.inbox_read(block_id, false, None).unwrap();
    assert_eq!(snap.messages.len(), 1);
    assert_eq!(snap.messages[0].body, "hello over ssh");

    let _ = second.request(ClientRequest::Shutdown);
    drop(client);
    drop(second);
    server_task.abort();
}
