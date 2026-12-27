//! Offline black-box contract tests for Slice 5 Ticket 03:
//! shared `TunnelProvider` / `TunnelManager`, built-in `cloudflared-tunnel` (quick tunnel only,
//! `api.trycloudflare.com` echo exclusion, custom `binaryPath`, `ephemeral`), built-in
//! `tailscale-funnel` (foreground only — never `--bg`, `[443, 8443, 10000]` locked port pool,
//! fail-closed status parsing, `stable`), `ManagedProcessLedger` tracking & shutdown cleanup,
//! `error` vs `closed` semantics with retry, and Session WS RPCs (`tunnel.*` + `observe`).

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::tunnels::{
    CLOUDFLARED_PROVIDER_ID, CloudflaredConfig, CloudflaredTunnelProvider, TAILSCALE_PROVIDER_ID,
    TailscaleFunnelConfig, TailscaleFunnelProvider, TunnelManager,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::tunnels::{
    TunnelExposure, TunnelExposureState, TunnelExposureTarget, TunnelProviderAvailability,
    TunnelStability,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

const FAKE_CLOUDFLARED_SRC: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::thread;
use std::time::Duration;

fn log_line(path: &str, msg: &str) {
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = env::var("FAKE_CF_MODE").unwrap_or_else(|_| "normal".to_owned());
    let log_path = env::var("FAKE_CF_LOG").unwrap_or_default();
    let pid_path = env::var("FAKE_CF_PID").unwrap_or_default();
    let marker = args.join(" ");
    log_line(&log_path, &format!("ARGS:{marker}"));

    if args.len() == 1 && args[0] == "--version" {
        if mode == "unavailable" {
            eprintln!("cloudflared unavailable");
            std::process::exit(1);
        }
        println!("cloudflared version 2026.1.0 (built fake)");
        return;
    }

    if !pid_path.is_empty() {
        let _ = fs::write(&pid_path, std::process::id().to_string());
    }

    match mode.as_str() {
        "api_echo_then_real" => {
            eprintln!("ERR failed to contact https://api.trycloudflare.com/tunnel");
            eprintln!("INF +------------------------------------------------------------+");
            eprintln!("INF |  https://real-quick-123.trycloudflare.com                  |");
            eprintln!("INF +------------------------------------------------------------+");
            let _ = io::stderr().flush();
            thread::sleep(Duration::from_secs(60));
        }
        "api_echo_only" => {
            eprintln!("ERR https://api.trycloudflare.com/tunnel returned 500");
            let _ = io::stderr().flush();
            thread::sleep(Duration::from_secs(60));
        }
        "stdout_url" => {
            println!("https://From-Stdout-42.trycloudflare.com");
            let _ = io::stdout().flush();
            thread::sleep(Duration::from_secs(60));
        }
        "crash_after_ready" => {
            let crash_flag = env::var("FAKE_CF_CRASH_FLAG").unwrap_or_default();
            if crash_flag.is_empty() || !std::path::Path::new(&crash_flag).exists() {
                if !crash_flag.is_empty() {
                    let _ = fs::write(&crash_flag, "1");
                }
                eprintln!("https://ephemeral-crash.trycloudflare.com");
                let _ = io::stderr().flush();
                thread::sleep(Duration::from_millis(150));
                std::process::exit(2);
            } else {
                eprintln!("https://ephemeral-recovered.trycloudflare.com");
                let _ = io::stderr().flush();
                thread::sleep(Duration::from_secs(60));
            }
        }
        "exit_before_ready" => {
            eprintln!("fatal tunnel startup failure");
            let _ = io::stderr().flush();
            std::process::exit(1);
        }
        _ => {
            eprintln!("INF Thank you for trying Cloudflare Tunnel.");
            eprintln!("INF |  https://quick-tunnel-ok.trycloudflare.com                 |");
            let _ = io::stderr().flush();
            thread::sleep(Duration::from_secs(60));
        }
    }
}
"#;

const FAKE_TAILSCALE_SRC: &str = r##"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::thread;
use std::time::Duration;

fn log_line(path: &str, msg: &str) {
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = env::var("FAKE_TS_MODE").unwrap_or_else(|_| "normal".to_owned());
    let log_path = env::var("FAKE_TS_LOG").unwrap_or_default();
    let pid_path = env::var("FAKE_TS_PID").unwrap_or_default();
    let status_file = env::var("FAKE_TS_STATUS_FILE").unwrap_or_default();
    let funnel_status_file = env::var("FAKE_TS_FUNNEL_STATUS_FILE").unwrap_or_default();
    log_line(&log_path, &format!("ARGS:{}", args.join(" ")));

    if args.as_slice() == ["status", "--json"] {
        if !status_file.is_empty() {
            if let Ok(content) = fs::read_to_string(&status_file) {
                println!("{content}");
                return;
            }
        }
        match mode.as_str() {
            "stopped" => {
                println!(r#"{{"BackendState":"Stopped","Self":{{"DNSName":"node.ts.net.","CapMap":{{"funnel":true}}}}}}"#);
                return;
            }
            "no_cap" => {
                println!(r#"{{"BackendState":"Running","Self":{{"DNSName":"node.ts.net.","CapMap":{{}}}}}}"#);
                return;
            }
            "bad_status_json" => {
                println!("not-json");
                return;
            }
            _ => {
                println!(r#"{{"BackendState":"Running","Self":{{"DNSName":"dev-box.tail123.ts.net.","Capabilities":["https://tailscale.com/cap/funnel"]}}}}"#);
                return;
            }
        }
    }

    if args.as_slice() == ["funnel", "status", "--json"] {
        if !funnel_status_file.is_empty() {
            if let Ok(content) = fs::read_to_string(&funnel_status_file) {
                println!("{content}");
                return;
            }
        }
        match mode.as_str() {
            "funnel_status_fail" => {
                eprintln!("failed to query funnel status");
                std::process::exit(1);
            }
            "funnel_status_malformed" => {
                println!("{{bad json");
                return;
            }
            "port_443_busy" => {
                println!(r#"{{"TCP":{{"443":{{"HTTPS":true}}}},"Web":{{"dev-box.tail123.ts.net:8443":{{}}}},"AllowFunnel":{{"dev-box.tail123.ts.net:443":true}}}}"#);
                return;
            }
            "all_ports_busy" => {
                println!(r#"{{"TCP":{{"443":{{}},"8443":{{}}}},"AllowFunnel":{{"dev-box.tail123.ts.net:10000":true}}}}"#);
                return;
            }
            _ => {
                println!(r#"{{"TCP":{{}},"Web":{{}},"AllowFunnel":{{}}}}"#);
                return;
            }
        }
    }

    if args.first().map(String::as_str) == Some("funnel") {
        if args.iter().any(|a| a == "--bg") {
            eprintln!("FORBIDDEN --bg flag passed");
            std::process::exit(99);
        }
        if !pid_path.is_empty() {
            let _ = fs::write(&pid_path, std::process::id().to_string());
        }
        println!("Available on the internet:");
        println!("https://dev-box.tail123.ts.net/");
        let _ = io::stdout().flush();
        thread::sleep(Duration::from_secs(60));
        return;
    }

    eprintln!("unexpected args: {args:?}");
    std::process::exit(2);
}
"##;

fn compile_fake_bin(dir: &Path, name: &str, src: &str) -> PathBuf {
    let rs = dir.join(format!("{name}.rs"));
    let exe = if cfg!(windows) {
        dir.join(format!("{name}.exe"))
    } else {
        dir.join(name)
    };
    fs::write(&rs, src).expect("write fake rs");
    let status = Command::new("rustc")
        .args(["-O", "-o"])
        .arg(&exe)
        .arg(&rs)
        .status()
        .expect("invoke rustc");
    assert!(status.success(), "rustc failed compiling {name}");
    exe
}

fn is_pid_alive(pid: u32) -> bool {
    lyrel_daemon::pid_lock::is_pid_running(pid)
}

async fn wait_for_pid_exit(pid: u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !is_pid_alive(pid) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "child pid {pid} still alive after close"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn cloudflared_quick_tunnel_lifecycle_and_api_echo_exclusion() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_cloudflared", FAKE_CLOUDFLARED_SRC);
    let ledger = Arc::new(ManagedProcessLedger::system(temp.path()));
    let log_file = temp.path().join("cf.log");
    let pid_file = temp.path().join("cf.pid");

    let provider = Arc::new(CloudflaredTunnelProvider::new(
        CloudflaredConfig {
            binary_path: bin.to_string_lossy().into_owned(),
            probe_timeout: Duration::from_secs(5),
            ready_timeout: Duration::from_secs(5),
            force_kill_delay: Duration::from_secs(2),
            extra_env: vec![
                ("FAKE_CF_MODE".to_owned(), "api_echo_then_real".to_owned()),
                (
                    "FAKE_CF_LOG".to_owned(),
                    log_file.to_string_lossy().into_owned(),
                ),
                (
                    "FAKE_CF_PID".to_owned(),
                    pid_file.to_string_lossy().into_owned(),
                ),
            ],
        },
        Arc::clone(&ledger),
    ));

    let manager = Arc::new(TunnelManager::with_providers(
        Arc::clone(&ledger),
        vec![provider],
    ));

    let providers = manager.list_providers().await;
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].id, CLOUDFLARED_PROVIDER_ID);
    assert_eq!(providers[0].plugin_id, "cloudflared-tunnel");
    assert!(matches!(
        providers[0].availability,
        TunnelProviderAvailability::Available { .. }
    ));

    let exposure = manager
        .open_exposure(
            Some("mcp-server".to_owned()),
            CLOUDFLARED_PROVIDER_ID,
            TunnelExposureTarget {
                host: "::1".to_owned(),
                port: 12345,
                label: Some("MCP".to_owned()),
                slug: Some("lyrel-mcp".to_owned()),
            },
        )
        .await
        .expect("open cloudflared exposure");

    assert_eq!(exposure.state, TunnelExposureState::Ready);
    assert_eq!(
        exposure.url.as_deref(),
        Some("https://real-quick-123.trycloudflare.com")
    );
    assert_eq!(exposure.stability, Some(TunnelStability::Ephemeral));

    let args_log = fs::read_to_string(&log_file).unwrap();
    assert!(
        args_log.contains("ARGS:tunnel --no-autoupdate --url http://[::1]:12345"),
        "unexpected args log: {args_log}"
    );

    // Registered in ManagedProcessLedger (registration runs off the async executor).
    let reg_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if ledger
            .list()
            .iter()
            .any(|r| r.owner.provider == CLOUDFLARED_PROVIDER_ID)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < reg_deadline,
            "expected cloudflared in ManagedProcessLedger"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(is_pid_alive(pid));

    // Explicit close -> closed + process terminated + ledger removed.
    let closed = manager.close_exposure("mcp-server").await.unwrap();
    assert!(closed);
    wait_for_pid_exit(pid).await;

    let after = manager.get_exposure("mcp-server").unwrap();
    assert_eq!(after.state, TunnelExposureState::Closed);
    assert!(after.url.is_none());
    assert!(
        !ledger
            .list()
            .iter()
            .any(|r| r.owner.provider == CLOUDFLARED_PROVIDER_ID),
        "expected cloudflared removed from ManagedProcessLedger after close"
    );
}

#[tokio::test]
async fn cloudflared_api_echo_only_times_out_to_error_not_closed() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_cf_echo", FAKE_CLOUDFLARED_SRC);
    let ledger = Arc::new(ManagedProcessLedger::system(temp.path()));
    let provider = Arc::new(CloudflaredTunnelProvider::new(
        CloudflaredConfig {
            binary_path: bin.to_string_lossy().into_owned(),
            probe_timeout: Duration::from_secs(5),
            ready_timeout: Duration::from_millis(600),
            force_kill_delay: Duration::from_secs(2),
            extra_env: vec![("FAKE_CF_MODE".to_owned(), "api_echo_only".to_owned())],
        },
        Arc::clone(&ledger),
    ));
    let manager = Arc::new(TunnelManager::with_providers(ledger, vec![provider]));

    let err = manager
        .open_exposure(
            Some("echo-test".to_owned()),
            CLOUDFLARED_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 8080,
                label: None,
                slug: None,
            },
        )
        .await
        .expect_err("api.trycloudflare.com must be excluded");
    assert_eq!(err.code(), "tunnel_timeout");

    let snap = manager.get_exposure("echo-test").unwrap();
    assert_eq!(snap.state, TunnelExposureState::Error);
    assert!(snap.error.is_some());
}

#[tokio::test]
async fn cloudflared_crash_transitions_to_error_and_allows_retry() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_cf_crash", FAKE_CLOUDFLARED_SRC);
    let ledger = Arc::new(ManagedProcessLedger::system(temp.path()));
    let flag = temp.path().join("crashed_once");
    let provider = Arc::new(CloudflaredTunnelProvider::new(
        CloudflaredConfig {
            binary_path: bin.to_string_lossy().into_owned(),
            probe_timeout: Duration::from_secs(5),
            ready_timeout: Duration::from_secs(5),
            force_kill_delay: Duration::from_secs(2),
            extra_env: vec![
                ("FAKE_CF_MODE".to_owned(), "crash_after_ready".to_owned()),
                (
                    "FAKE_CF_CRASH_FLAG".to_owned(),
                    flag.to_string_lossy().into_owned(),
                ),
            ],
        },
        Arc::clone(&ledger),
    ));
    let manager = Arc::new(TunnelManager::with_providers(ledger, vec![provider]));
    let mut rx = manager.subscribe_exposures();

    let first = manager
        .open_exposure(
            Some("retry-me".to_owned()),
            CLOUDFLARED_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 9000,
                label: None,
                slug: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(first.state, TunnelExposureState::Ready);

    // Wait for unexpected crash to surface as Error (NEVER Closed).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let crashed = loop {
        let evt = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("expected error event")
            .expect("broadcast ok");
        if evt.id == "retry-me" && evt.state == TunnelExposureState::Error {
            break evt;
        }
        assert_ne!(
            evt.state,
            TunnelExposureState::Closed,
            "unexpected exit must never masquerade as closed"
        );
    };
    assert!(crashed.error.is_some());

    // Retry with same id and provider_id succeeds.
    let second = manager
        .open_exposure(
            Some("retry-me".to_owned()),
            CLOUDFLARED_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 9000,
                label: None,
                slug: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(second.state, TunnelExposureState::Ready);
    assert_eq!(
        second.url.as_deref(),
        Some("https://ephemeral-recovered.trycloudflare.com")
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn tailscale_funnel_foreground_only_port_pool_and_fail_closed() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_tailscale", FAKE_TAILSCALE_SRC);
    let ledger = Arc::new(ManagedProcessLedger::system(temp.path()));
    let log_file = temp.path().join("ts.log");
    let pid_file = temp.path().join("ts.pid");

    let provider = Arc::new(TailscaleFunnelProvider::new(
        TailscaleFunnelConfig {
            binary_path: bin.to_string_lossy().into_owned(),
            probe_timeout: Duration::from_secs(5),
            ready_timeout: Duration::from_secs(5),
            force_kill_delay: Duration::from_secs(2),
            ports: vec![443, 8443, 10000],
            extra_env: vec![
                ("FAKE_TS_MODE".to_owned(), "port_443_busy".to_owned()),
                (
                    "FAKE_TS_LOG".to_owned(),
                    log_file.to_string_lossy().into_owned(),
                ),
                (
                    "FAKE_TS_PID".to_owned(),
                    pid_file.to_string_lossy().into_owned(),
                ),
            ],
        },
        Arc::clone(&ledger),
    ));
    let manager = Arc::new(TunnelManager::with_providers(
        Arc::clone(&ledger),
        vec![provider],
    ));

    // 443 (TCP + AllowFunnel) and 8443 (Web) are busy -> must allocate 10000!
    let exp = manager
        .open_exposure(
            Some("ts-1".to_owned()),
            TAILSCALE_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 7777,
                label: Some("MCP".to_owned()),
                slug: None,
            },
        )
        .await
        .expect("open tailscale funnel on port 10000");

    assert_eq!(exp.state, TunnelExposureState::Ready);
    assert_eq!(
        exp.url.as_deref(),
        Some("https://dev-box.tail123.ts.net:10000")
    );
    assert_eq!(exp.stability, Some(TunnelStability::Stable));

    let args_log = fs::read_to_string(&log_file).unwrap();
    assert!(!args_log.contains("--bg"), "NEVER pass --bg: {args_log}");
    assert!(
        args_log.contains("ARGS:funnel --https=10000 http://127.0.0.1:7777"),
        "unexpected args log: {args_log}"
    );

    // Second concurrent open sees all 3 ports occupied (443, 8443 from status + 10000 reserved).
    let err = manager
        .open_exposure(
            Some("ts-2".to_owned()),
            TAILSCALE_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 7778,
                label: None,
                slug: None,
            },
        )
        .await
        .expect_err("all ports occupied must fail");
    assert_eq!(err.code(), "tunnel_ports_exhausted");

    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(manager.close_exposure("ts-1").await.unwrap());
    wait_for_pid_exit(pid).await;
    assert_eq!(
        manager.get_exposure("ts-1").unwrap().state,
        TunnelExposureState::Closed
    );

    // Immediately after close_exposure returns, port 10000 must already be released synchronously.
    let reopened = manager
        .open_exposure(
            Some("ts-1-reopen".to_owned()),
            TAILSCALE_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 7777,
                label: Some("MCP".to_owned()),
                slug: None,
            },
        )
        .await
        .expect("port 10000 must be immediately available after close_exposure returns");
    assert_eq!(
        reopened.url.as_deref(),
        Some("https://dev-box.tail123.ts.net:10000")
    );
    manager.shutdown().await;

    // Fail-closed when `tailscale funnel status --json` returns malformed JSON.
    let bad_provider = Arc::new(TailscaleFunnelProvider::new(
        TailscaleFunnelConfig {
            binary_path: bin.to_string_lossy().into_owned(),
            probe_timeout: Duration::from_secs(5),
            ready_timeout: Duration::from_secs(5),
            force_kill_delay: Duration::from_secs(2),
            ports: vec![443, 8443, 10000],
            extra_env: vec![(
                "FAKE_TS_MODE".to_owned(),
                "funnel_status_malformed".to_owned(),
            )],
        },
        Arc::clone(&ledger),
    ));
    let bad_mgr = Arc::new(TunnelManager::with_providers(ledger, vec![bad_provider]));
    let err = bad_mgr
        .open_exposure(
            Some("ts-bad".to_owned()),
            TAILSCALE_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 7779,
                label: None,
                slug: None,
            },
        )
        .await
        .expect_err("malformed funnel status JSON must fail closed");
    assert_eq!(err.code(), "tunnel_status_error");
}

#[tokio::test]
async fn tailscale_funnel_concurrent_opens_allocate_distinct_ports() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_ts_conc", FAKE_TAILSCALE_SRC);
    let ledger = Arc::new(ManagedProcessLedger::system(temp.path()));
    let provider = Arc::new(TailscaleFunnelProvider::new(
        TailscaleFunnelConfig {
            binary_path: bin.to_string_lossy().into_owned(),
            probe_timeout: Duration::from_secs(5),
            ready_timeout: Duration::from_secs(5),
            force_kill_delay: Duration::from_secs(2),
            ports: vec![443, 8443, 10000],
            extra_env: vec![("FAKE_TS_MODE".to_owned(), "normal".to_owned())],
        },
        Arc::clone(&ledger),
    ));
    let manager = Arc::new(TunnelManager::with_providers(ledger, vec![provider]));

    let m1 = Arc::clone(&manager);
    let m2 = Arc::clone(&manager);
    let (r1, r2) = tokio::join!(
        m1.open_exposure(
            Some("c-1".to_owned()),
            TAILSCALE_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 8001,
                label: None,
                slug: None,
            },
        ),
        m2.open_exposure(
            Some("c-2".to_owned()),
            TAILSCALE_PROVIDER_ID,
            TunnelExposureTarget {
                host: "127.0.0.1".to_owned(),
                port: 8002,
                label: None,
                slug: None,
            },
        ),
    );
    let u1 = r1.unwrap().url.unwrap();
    let u2 = r2.unwrap().url.unwrap();
    assert_ne!(u1, u2, "concurrent opens must not allocate the same port");
    let urls: HashSet<&str> = [u1.as_str(), u2.as_str()].into_iter().collect();
    assert!(urls.contains("https://dev-box.tail123.ts.net"));
    assert!(urls.contains("https://dev-box.tail123.ts.net:8443"));

    manager.shutdown().await;
}

async fn start_daemon_with_fake_tunnels(
    home: &TempDir,
    cf_bin: &Path,
    ts_bin: &Path,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_s5_t03".to_owned(),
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
    .expect("SharedDaemonState::initialize");

    let ledger = Arc::clone(&state.managed_processes);
    let tunnels = Arc::new(TunnelManager::with_providers(
        Arc::clone(&ledger),
        vec![
            Arc::new(CloudflaredTunnelProvider::new(
                CloudflaredConfig {
                    binary_path: cf_bin.to_string_lossy().into_owned(),
                    probe_timeout: Duration::from_secs(5),
                    ready_timeout: Duration::from_secs(5),
                    force_kill_delay: Duration::from_secs(2),
                    extra_env: Vec::new(),
                },
                Arc::clone(&ledger),
            )),
            Arc::new(TailscaleFunnelProvider::new(
                TailscaleFunnelConfig {
                    binary_path: ts_bin.to_string_lossy().into_owned(),
                    probe_timeout: Duration::from_secs(5),
                    ready_timeout: Duration::from_secs(5),
                    force_kill_delay: Duration::from_secs(2),
                    ports: vec![443, 8443, 10000],
                    extra_env: Vec::new(),
                },
                ledger,
            )),
        ],
    ));
    state = state.with_tunnels(tunnels);
    let state = Arc::new(state);
    let config = HttpServerConfig {
        server_id: "srv_s5_t03".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server = DaemonHttpServer::bind(
        "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
        Arc::clone(&state),
        config,
    )
    .await
    .unwrap();
    (server, state)
}

async fn connect_and_admit(
    addr: SocketAddr,
    state: &SharedDaemonState,
    perms: Vec<DaemonPermission>,
    label: &str,
) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();

    // Admit owner first via loopback open mode if full owner perms, else issue an invitation.
    let (invite_token, use_device) = if perms.contains(&DaemonPermission::TunnelManage) {
        (None, false)
    } else {
        let (mut owner_ws, _) = connect_open_ws(addr, &format!("owner_for_{label}")).await;
        owner_ws
            .send(Message::Text(
                json!({
                    "type": "session",
                    "message": {
                        "type": "access.invitation.create.request",
                        "requestId": format!("inv-{label}"),
                        "targetKind": "new_account",
                        "targetLabel": label,
                        "targetPermissions": perms,
                        "expiresInMs": 60_000,
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let inv = read_until_type(&mut owner_ws, "access.invitation.create.response").await;
        let tok = inv["payload"]["token"].as_str().unwrap().to_owned();
        let _ = owner_ws.close(None).await;
        (Some(tok), true)
    };
    let _ = state;

    if !use_device {
        return connect_open_ws(addr, label).await;
    }

    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).unwrap();
    let pub_b64 = ed25519_public_key_b64(&seed);
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": format!("cli_{label}"),
        "clientType": "browser",
        "device": {
            "alg": "ed25519",
            "publicKeyB64": pub_b64,
            "label": label
        },
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    if let Some(tok) = invite_token {
        hello["invite"] = json!(tok);
    }
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();

    let challenge = read_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let nonce = challenge["nonce"].as_str().unwrap();
    let server_id = challenge["serverId"].as_str().unwrap();
    let daemon_pk = challenge["daemonPublicKeyB64"].as_str().unwrap();
    let sig = sign_device_auth(&seed, server_id, daemon_pk, nonce);
    let proof = json!({
        "type": "hello.proof",
        "alg": "ed25519",
        "signatureB64": sig
    });
    ws.send(Message::Text(proof.to_string().into()))
        .await
        .unwrap();

    let env = read_json(&mut ws).await;
    assert_eq!(env["type"], "session");
    assert_eq!(env["message"]["payload"]["status"], "server_info");
    (ws, env["message"].clone())
}

async fn connect_open_ws(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let env = read_json(&mut ws).await;
    assert_eq!(env["type"], "session");
    assert_eq!(env["message"]["payload"]["status"], "server_info");
    (ws, env["message"].clone())
}

async fn send_session(ws: &mut WsStream, message: Value) {
    ws.send(Message::Text(
        json!({
            "type": "session",
            "message": message,
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
}

async fn read_json(ws: &mut WsStream) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for ws frame")
            .expect("ws stream ended")
            .expect("ws error");
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn read_session_msg(ws: &mut WsStream) -> Value {
    loop {
        let env = read_json(ws).await;
        if env["type"] == "session" {
            return env["message"].clone();
        }
    }
}

async fn read_until_type(ws: &mut WsStream, expected_type: &str) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for expected ws frame")
            .expect("ws stream ended")
            .expect("ws error");
        if let Message::Text(text) = frame {
            let v: Value = serde_json::from_str(&text).unwrap();
            let inner = if v["type"] == "session" {
                &v["message"]
            } else {
                &v
            };
            if inner["type"] == expected_type {
                return inner.clone();
            }
        }
    }
}

#[tokio::test]
async fn ws_tunnel_rpcs_observe_authorization_and_feature_flag() {
    let temp = TempDir::new().unwrap();
    let cf_bin = compile_fake_bin(temp.path(), "fake_cf_ws", FAKE_CLOUDFLARED_SRC);
    let ts_bin = compile_fake_bin(temp.path(), "fake_ts_ws", FAKE_TAILSCALE_SRC);
    let (server, state) = start_daemon_with_fake_tunnels(&temp, &cf_bin, &ts_bin).await;
    let addr = server.local_addr();

    let (mut ws, server_info) = connect_and_admit(
        addr,
        &state,
        vec![DaemonPermission::DaemonRead, DaemonPermission::TunnelManage],
        "owner",
    )
    .await;

    // Feature flags flipped on (including OAuth in Ticket 05).
    let features = &server_info["payload"]["features"];
    assert_eq!(features["tunnelProviders"], true);
    assert_eq!(features["mcpServerOAuth"], true);

    // 1. providers.list
    send_session(
        &mut ws,
        json!({
            "type": "tunnel.providers.list.request",
            "requestId": "req-providers"
        }),
    )
    .await;
    let prov_resp = read_until_type(&mut ws, "tunnel.providers.list.response").await;
    assert_eq!(prov_resp["payload"]["requestId"], "req-providers");
    let prov_ids: Vec<&str> = prov_resp["payload"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(prov_ids, vec!["cloudflared", "tailscale-funnel"]);

    // 2. exposures.list with observe: true
    send_session(
        &mut ws,
        json!({
            "type": "tunnel.exposures.list.request",
            "requestId": "req-list",
            "observe": true
        }),
    )
    .await;
    let list_resp = read_until_type(&mut ws, "tunnel.exposures.list.response").await;
    let sub_id = list_resp["payload"]["subscriptionId"]
        .as_str()
        .expect("subscriptionId expected when observe: true")
        .to_owned();
    assert_eq!(
        list_resp["payload"]["exposures"].as_array().unwrap().len(),
        0
    );

    // 3. exposure.open
    send_session(
        &mut ws,
        json!({
            "type": "tunnel.exposure.open.request",
            "requestId": "req-open",
            "providerId": "cloudflared",
            "host": "127.0.0.1",
            "port": 5555,
            "id": "ws-exp-1",
            "label": "WS Test"
        }),
    )
    .await;

    let mut saw_connecting = false;
    let mut saw_ready = false;
    let open_resp = loop {
        let msg = read_session_msg(&mut ws).await;
        match msg["type"].as_str() {
            Some("tunnel.exposure.changed") => {
                assert_eq!(msg["payload"]["subscriptionId"], sub_id);
                let exp: TunnelExposure =
                    serde_json::from_value(msg["payload"]["exposure"].clone()).unwrap();
                if exp.state == TunnelExposureState::Connecting {
                    saw_connecting = true;
                }
                if exp.state == TunnelExposureState::Ready {
                    saw_ready = true;
                }
            }
            Some("tunnel.exposure.open.response") => break msg,
            _ => {}
        }
    };
    assert_eq!(open_resp["payload"]["requestId"], "req-open");
    assert_eq!(open_resp["payload"]["exposure"]["state"], "ready");
    assert!(saw_connecting || saw_ready);

    // 4. Read-only peer cannot open or close exposures.
    let (mut ro_ws, _) =
        connect_and_admit(addr, &state, vec![DaemonPermission::DaemonRead], "ro").await;
    send_session(
        &mut ro_ws,
        json!({
            "type": "tunnel.exposure.close.request",
            "requestId": "req-ro-close",
            "exposureId": "ws-exp-1"
        }),
    )
    .await;
    let denied = read_until_type(&mut ro_ws, "rpc_error").await;
    assert_eq!(denied["payload"]["requestId"], "req-ro-close");

    // 5. exposure.close
    send_session(
        &mut ws,
        json!({
            "type": "tunnel.exposure.close.request",
            "requestId": "req-close",
            "exposureId": "ws-exp-1"
        }),
    )
    .await;
    let mut saw_closed_event = false;
    let close_resp = loop {
        let msg = read_session_msg(&mut ws).await;
        match msg["type"].as_str() {
            Some("tunnel.exposure.changed") => {
                if msg["payload"]["exposure"]["id"] == "ws-exp-1"
                    && msg["payload"]["exposure"]["state"] == "closed"
                {
                    saw_closed_event = true;
                }
            }
            Some("tunnel.exposure.close.response") => break msg,
            _ => {}
        }
    };
    assert_eq!(close_resp["payload"]["exposureId"], "ws-exp-1");
    assert_eq!(close_resp["payload"]["closed"], true);
    if !saw_closed_event {
        let evt = read_until_type(&mut ws, "tunnel.exposure.changed").await;
        assert_eq!(evt["payload"]["exposure"]["state"], "closed");
    }

    // 6. Verify tailscale-funnel also opens cleanly over WS and emits stable URL.
    send_session(
        &mut ws,
        json!({
            "type": "tunnel.exposure.open.request",
            "requestId": "req-open-ts",
            "providerId": "tailscale-funnel",
            "host": "127.0.0.1",
            "port": 5556,
            "id": "ws-exp-ts"
        }),
    )
    .await;
    let ts_resp = read_until_type(&mut ws, "tunnel.exposure.open.response").await;
    assert_eq!(ts_resp["payload"]["exposure"]["state"], "ready");
    assert_eq!(ts_resp["payload"]["exposure"]["stability"], "stable");
    assert_eq!(
        ts_resp["payload"]["exposure"]["url"],
        "https://dev-box.tail123.ts.net"
    );

    server.shutdown().await;
}
