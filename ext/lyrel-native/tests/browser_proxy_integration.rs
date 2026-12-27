//! End-to-end integration tests for `ext/lyrel-native` remote SOCKS5 proxy multiplexing
//! against a real local `lyrel-daemon` `NetworkTunnelService`:
//! - Multiple browser profiles on the same remote host SHARE a single loopback `127.0.0.1:<port>`
//!   and a single `network-tunnel` 16B binary WebSocket connection.
//! - Post-DNS SSRF / IMDSv2 targets (`169.254.0.0/16`, `100.100.100.200`, `fe80::/10`,
//!   `fd00:ec2::254`, `::ffff:0:0/96`, `metadata.google.internal`, `metadata.goog`) are blocked.
//! - Credential/session revocation triggers `4401` real-time teardown closing the proxy tunnel
//!   and rejecting subsequent connections.
//! - Zero proxy secrets/tickets appear in `Debug` output.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, AdmissionSessionKind, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::network_tunnel::{
    DnsResolveFuture, NetworkTunnelConfig, NetworkTunnelService, TunnelDnsResolver,
    TunnelTicketBinding,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::revocation::RevocationEvent;
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_native::browser_proxy::{RemoteBrowserProxyPool, TunnelTicketSpec};
use lyrel_protocol::envelope::DaemonPermission;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct MapDnsResolver {
    records: HashMap<String, Vec<IpAddr>>,
}

impl TunnelDnsResolver for MapDnsResolver {
    fn resolve(&self, host: &str, _port: u16) -> DnsResolveFuture {
        let key = host.to_ascii_lowercase();
        let res = match self.records.get(&key) {
            Some(ips) => Ok(ips.clone()),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "unknown host")),
        };
        Box::pin(async move { res })
    }
}

async fn start_daemon(
    records: HashMap<String, Vec<IpAddr>>,
) -> (TempDir, DaemonHttpServer, Arc<SharedDaemonState>) {
    let home = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_browser_proxy_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let mut state = SharedDaemonState::initialize(
        db,
        access,
        Arc::new(ActiveSessionRegistry::new()),
        Arc::new(SessionDelivery::new()),
        home.path().to_path_buf(),
    )
    .unwrap();
    let cfg = NetworkTunnelConfig {
        dns_resolver: Arc::new(MapDnsResolver { records }),
        ..NetworkTunnelConfig::default()
    };
    let tunnel_svc = NetworkTunnelService::new(Arc::clone(&state.revocation), cfg);
    state = state.with_network_tunnel(tunnel_svc);
    let state = Arc::new(state);
    let server = DaemonHttpServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&state),
        HttpServerConfig {
            server_id: "srv_browser_proxy_test".to_owned(),
            worker_pid: std::process::id(),
            allowed_hosts: HashSet::new(),
            allowed_origins: HashSet::new(),
            bearer_token: None,
            internal_token: None,
            ws_timing: ServerTimingConfig::default(),
            static_dir: None,
        },
    )
    .await
    .unwrap();
    (home, server, state)
}

async fn spawn_echo_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if sock.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });
    (addr, task)
}

async fn socks5_connect_domain(
    proxy: SocketAddr,
    host: &str,
    port: u16,
) -> io::Result<(TcpStream, u8)> {
    let mut stream = TcpStream::connect(proxy).await?;
    // Greeting: VER=5, NMETHODS=1, NO_AUTH=0
    stream.write_all(&[0x05, 0x01, 0x00]).await?;
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice).await?;
    assert_eq!(choice, [0x05, 0x00], "expected SOCKS5 NO_AUTH selection");

    // Request: VER=5, CMD=CONNECT(1), RSV=0, ATYP=DOMAIN(3), len, host, port BE
    let host_bytes = host.as_bytes();
    let mut req = Vec::with_capacity(7 + host_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    req.extend_from_slice(host_bytes);
    req.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&req).await?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).await?;
    assert_eq!(hdr[0], 0x05);
    let rep = hdr[1];
    match hdr[3] {
        0x01 => {
            let mut rest = [0u8; 6];
            stream.read_exact(&mut rest).await?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut rest = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut rest).await?;
        }
        0x04 => {
            let mut rest = [0u8; 18];
            stream.read_exact(&mut rest).await?;
        }
        other => panic!("unexpected SOCKS5 ATYP {other}"),
    }
    Ok((stream, rep))
}

fn issue_ticket(
    state: &SharedDaemonState,
    session_id: &str,
    credential_id: Option<&str>,
) -> String {
    let issued = state
        .network_tunnel
        .issue_ticket(TunnelTicketBinding {
            principal_id: "acct_owner".to_owned(),
            permissions: vec![
                DaemonPermission::WorkspaceRead,
                DaemonPermission::WorkspaceWrite,
            ],
            session_id: session_id.to_owned(),
            credential_id: credential_id.map(ToOwned::to_owned),
            admission: match credential_id {
                Some(cid) => AdmissionSessionKind::DeviceCredential {
                    credential_id: cid.to_owned(),
                },
                None => AdmissionSessionKind::OpenMode,
            },
            is_password_only: false,
            is_unprotected_relay: false,
        })
        .unwrap();
    issued.expose_secret().to_owned()
}

#[tokio::test]
async fn shares_single_port_multiplexes_profiles_blocks_ssrf_and_tears_down_on_4401() {
    let (echo_addr, echo_task) = spawn_echo_server().await;

    let mut records = HashMap::new();
    records.insert(
        "safe.local.test".to_owned(),
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    );
    records.insert(
        "mixed-imds.test".to_owned(),
        vec![
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        ],
    );

    let (_home, server, state) = start_daemon(records).await;
    let ticket = issue_ticket(&state, "sess_proxy_1", Some("cred_proxy_1"));
    let ws_url = format!("ws://{}/ws/tunnel", server.local_addr());

    let pool = RemoteBrowserProxyPool::new();
    let spec = TunnelTicketSpec::new(ws_url, ticket.clone());
    assert!(
        !format!("{spec:?}").contains(&ticket),
        "ticket must be redacted from Debug"
    );

    let p_default = pool
        .ensure_proxy("host-remote-1", "default", spec.clone())
        .await
        .unwrap();
    let p_work = pool
        .ensure_proxy("host-remote-1", "work", spec)
        .await
        .unwrap();
    assert_eq!(
        p_default, p_work,
        "multiple profiles must share one loopback port"
    );
    assert_eq!(p_default.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(
        state.network_tunnel.active_tunnel_count(),
        1,
        "multiple profiles must share a single network-tunnel WebSocket"
    );

    // Safe loopback / DNS-resolved targets succeed concurrently (multiplexed).
    let (mut s1, r1) = socks5_connect_domain(p_default, "safe.local.test", echo_addr.port())
        .await
        .unwrap();
    let (mut s2, r2) = socks5_connect_domain(p_work, "127.0.0.1", echo_addr.port())
        .await
        .unwrap();
    assert_eq!(r1, 0x00);
    assert_eq!(r2, 0x00);

    s1.write_all(b"profile-default-hello").await.unwrap();
    s2.write_all(b"profile-work-world").await.unwrap();
    let mut b1 = [0u8; 21];
    let mut b2 = [0u8; 18];
    s1.read_exact(&mut b1).await.unwrap();
    s2.read_exact(&mut b2).await.unwrap();
    assert_eq!(&b1, b"profile-default-hello");
    assert_eq!(&b2, b"profile-work-world");

    // Verify TCP half-close: client shuts down write side and still receives full echoed reply.
    s1.write_all(b"half-close-check").await.unwrap();
    s1.shutdown().await.unwrap();
    let mut b_hc = Vec::new();
    s1.read_to_end(&mut b_hc).await.unwrap();
    assert_eq!(&b_hc, b"half-close-check");

    // Full SSRF / IMDSv2 block matrix post-DNS.
    let blocked_targets = [
        "169.254.169.254",
        "169.254.0.1",
        "100.100.100.200",
        "fe80::1",
        "fd00:ec2::254",
        "::ffff:169.254.169.254",
        "metadata.google.internal",
        "metadata.goog",
        "mixed-imds.test",
    ];
    for target in blocked_targets {
        let (_s, rep) = socks5_connect_domain(p_default, target, 80).await.unwrap();
        assert_eq!(
            rep, 0x02,
            "expected SOCKS5 policy-denied (0x02) for blocked target '{target}', got {rep:#x}"
        );
    }

    // Revoke credential -> daemon sends 4401, proxy tears down tunnel & rejects new connections.
    state
        .revocation
        .publish(RevocationEvent::CredentialRevoked {
            credential_id: "cred_proxy_1".to_owned(),
            principal_id: Some("acct_owner".to_owned()),
            reason: "Credential revoked in test".to_owned(),
        });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !pool.is_active("host-remote-1") && state.network_tunnel.active_tunnel_count() == 0 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "proxy did not tear down after 4401 revocation"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Further connections to the revoked loopback port must fail.
    let reconnect =
        tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(p_default)).await;
    assert!(
        !matches!(reconnect, Ok(Ok(_))),
        "revoked proxy port must reject further connections"
    );

    // Pool debug output never exposes the ticket.
    assert!(!format!("{pool:?}").contains(&ticket));

    echo_task.abort();
    server.shutdown().await;
}
