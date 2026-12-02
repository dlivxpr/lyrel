#![cfg(unix)]

use std::io::Read;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

use lyrel_core::daemon::protocol::{ClientMsg, DaemonMsg, ShellSpec, WinSize};
use lyrel_core::daemon::router::{RemoteRouter, RouteChannel, RouteHeader, negotiate};

const EXE: &str = env!("CARGO_BIN_EXE_lyrel-server");

const OUTPUT_TIMEOUT: Duration = Duration::from_secs(30);

fn win() -> WinSize {
    WinSize {
        cols: 80,
        rows: 24,
        cell_w: 8,
        cell_h: 17,
    }
}

fn plain_shell() -> ShellSpec {
    ShellSpec {
        program: "/bin/sh".to_string(),
        args: Vec::new(),
        args_are_lyrel_defaults: false,
    }
}

fn hub(dir: &Path, name: &str) -> (std::path::PathBuf, std::thread::JoinHandle<()>) {
    let path = dir.join(name);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let thread = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = stream.try_clone().unwrap();
        let (kind, payload) = lyrel_core::daemon::protocol::read_frame(&mut reader).unwrap();
        assert_eq!(kind, lyrel_core::daemon::router::ROUTE_KIND);
        let header = RouteHeader::decode(&payload).unwrap();
        let _ = RemoteRouter::route(stream, &header);
    });
    (path, thread)
}

fn pane_header(config_dir: &Path) -> RouteHeader {
    RouteHeader::local_stdio(
        EXE,
        &[
            "--stdio",
            "--pane",
            "--config-dir",
            &config_dir.to_string_lossy(),
        ],
    )
    .for_pane()
}

fn routed(dir: &Path, name: &str, config_dir: &Path) -> (UnixStream, std::thread::JoinHandle<()>) {
    let (path, thread) = hub(dir, name);
    let mut sock = UnixStream::connect(&path).unwrap();
    let ack = negotiate(&mut sock, &pane_header(config_dir)).expect("the route should be accepted");
    assert_eq!(ack.link.as_deref(), Some("local-stdio"));
    sock.set_read_timeout(Some(OUTPUT_TIMEOUT)).unwrap();
    lyrel_core::daemon::protocol::negotiate_pane(&mut sock).expect("matching routed pane protocol");
    (sock, thread)
}

fn read_until(sock: &mut UnixStream, needle: &str) -> String {
    let deadline = Instant::now() + OUTPUT_TIMEOUT;
    let mut seen = String::new();
    sock.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    while Instant::now() < deadline {
        match DaemonMsg::read(sock) {
            Ok(DaemonMsg::Output(bytes)) | Ok(DaemonMsg::Snapshot(bytes)) => {
                seen.push_str(&String::from_utf8_lossy(&bytes));
                if seen.contains(needle) {
                    return seen;
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => panic!("stream died waiting for {needle:?}: {e}\nsaw: {seen:?}"),
        }
    }
    panic!("timed out waiting for {needle:?}\nsaw: {seen:?}");
}

fn shutdown(dir: &Path, config_dir: &Path) {
    let (path, thread) = hub(dir, "shutdown.sock");
    if let Ok(mut sock) = UnixStream::connect(&path)
        && negotiate(&mut sock, &pane_header(config_dir)).is_ok()
    {
        let _ = ClientMsg::Shutdown.encode(&mut sock);
        let _ = sock.read(&mut [0u8; 64]);
    }
    let _ = thread.join();
}

#[test]
fn a_routed_pane_spawns_takes_input_and_survives_a_reconnect() {
    let dir = tempfile::TempDir::new().unwrap();
    let config = dir.path().join("remote-config");
    std::fs::create_dir_all(&config).unwrap();

    let (mut sock, hub_thread) = routed(dir.path(), "pane-1.sock", &config);
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 64 << 20,
        decoded_bytes: 128 << 20,
        offers: true,
    }
    .encode(&mut sock)
    .unwrap();
    ClientMsg::Spawn {
        cwd: Some(dir.path().to_path_buf()),
        size: win(),
        shell: Some(plain_shell()),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut sock)
    .unwrap();

    let pane_id = match DaemonMsg::read(&mut sock).unwrap() {
        DaemonMsg::Spawned { pane_id } => pane_id,
        other => panic!("expected Spawned through the router, got {other:?}"),
    };

    ClientMsg::Input(b"echo rou''ted-pane-alive\n".to_vec())
        .encode(&mut sock)
        .unwrap();
    read_until(&mut sock, "routed-pane-alive");

    // A routed live session must preserve a refused request's identity and
    // result even when there is no graphics mutation to carry it back.
    ClientMsg::GraphicsPressure { key: u64::MAX }
        .encode(&mut sock)
        .unwrap();
    loop {
        match DaemonMsg::read(&mut sock).expect("routed pressure completion") {
            DaemonMsg::GraphicsPressureResult { key, reclaimed } => {
                assert_eq!(key, u64::MAX);
                assert!(!reclaimed);
                break;
            }
            DaemonMsg::Error(error) => panic!("pressure broke routed session: {error}"),
            _ => {}
        }
    }

    ClientMsg::Detach.encode(&mut sock).unwrap();
    drop(sock);
    let _ = hub_thread.join();

    let (mut back, hub_thread) = routed(dir.path(), "pane-2.sock", &config);
    ClientMsg::Attach {
        pane_id,
        size: win(),
        allow_remote_clipboard_write: false,
    }
    .encode(&mut back)
    .unwrap();

    read_until(&mut back, "routed-pane-alive");

    ClientMsg::Input(b"echo st''ill-here\n".to_vec())
        .encode(&mut back)
        .unwrap();
    read_until(&mut back, "still-here");

    drop(back);
    let _ = hub_thread.join();
    shutdown(dir.path(), &config);
}

#[test]
fn a_routed_version_reply_names_the_resize_echo_feature() {
    let dir = tempfile::TempDir::new().unwrap();
    let config = dir.path().join("remote-config");
    std::fs::create_dir_all(&config).unwrap();

    let (mut sock, hub_thread) = routed(dir.path(), "version-1.sock", &config);
    ClientMsg::Version.encode(&mut sock).unwrap();
    let version = match DaemonMsg::read(&mut sock).unwrap() {
        DaemonMsg::Version(v) => v,
        other => panic!("expected Version through the router, got {other:?}"),
    };
    assert!(
        version.has_feature(lyrel_core::daemon::protocol::FEATURE_RESIZE_ECHO),
        "a routed daemon echoes Size like a local one; its features must say so: {:?}",
        version.features
    );
    drop(sock);
    let _ = hub_thread.join();

    shutdown(dir.path(), &config);
}

#[test]
fn the_channel_decides_which_dialect_the_route_carries() {
    let control = RouteHeader::local_stdio(EXE, &["--stdio"]);
    assert_eq!(control.channel, RouteChannel::Control);
    assert_eq!(control.clone().for_pane().channel, RouteChannel::Pane);

    let mut buf = Vec::new();
    control.clone().for_pane().write(&mut buf).unwrap();
    let (_, payload) = lyrel_core::daemon::protocol::read_frame(&mut buf.as_slice()).unwrap();
    let json = String::from_utf8(payload).unwrap();
    assert!(json.contains(r#""channel":"pane""#), "{json}");

    let legacy = r#"{"target":{"local_stdio":{"program":"x","args":[]}}}"#;
    let decoded = RouteHeader::decode(legacy.as_bytes()).unwrap();
    assert_eq!(decoded.channel, RouteChannel::Control);
}

#[test]
fn a_routed_kill_reaches_the_pane_it_names() {
    let dir = tempfile::TempDir::new().unwrap();
    let config = dir.path().join("remote-config");
    std::fs::create_dir_all(&config).unwrap();

    let (mut sock, hub_thread) = routed(dir.path(), "pane-1.sock", &config);
    ClientMsg::Spawn {
        cwd: Some(dir.path().to_path_buf()),
        size: win(),
        shell: Some(plain_shell()),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut sock)
    .unwrap();
    let pane_id = match DaemonMsg::read(&mut sock).unwrap() {
        DaemonMsg::Spawned { pane_id } => pane_id,
        other => panic!("expected Spawned, got {other:?}"),
    };
    ClientMsg::Detach.encode(&mut sock).unwrap();
    drop(sock);
    let _ = hub_thread.join();

    let (mut list, hub_thread) = routed(dir.path(), "list-1.sock", &config);
    ClientMsg::List.encode(&mut list).unwrap();
    let before = match DaemonMsg::read(&mut list).unwrap() {
        DaemonMsg::PaneList(panes) => panes,
        other => panic!("expected PaneList, got {other:?}"),
    };
    assert!(before.iter().any(|p| p.pane_id == pane_id), "{before:?}");
    drop(list);
    let _ = hub_thread.join();

    let (mut kill, hub_thread) = routed(dir.path(), "kill-1.sock", &config);
    ClientMsg::Kill { pane_id }.encode(&mut kill).unwrap();
    let _ = kill.shutdown(std::net::Shutdown::Write);
    drop(kill);
    let _ = hub_thread.join();

    let (mut list, hub_thread) = routed(dir.path(), "list-2.sock", &config);
    ClientMsg::List.encode(&mut list).unwrap();
    let after = match DaemonMsg::read(&mut list).unwrap() {
        DaemonMsg::PaneList(panes) => panes,
        other => panic!("expected PaneList, got {other:?}"),
    };
    assert!(!after.iter().any(|p| p.pane_id == pane_id), "{after:?}");
    drop(list);
    let _ = hub_thread.join();

    shutdown(dir.path(), &config);
}

#[test]
fn a_routed_pane_wake_restores_saved_history_screen_with_visual_separator() {
    let dir = tempfile::TempDir::new().unwrap();
    let config = dir.path().join("remote-config");
    std::fs::create_dir_all(&config).unwrap();

    // 1. Spawn a routed pane on the remote daemon and emit a marker.
    let (mut sock, hub_thread) = routed(dir.path(), "pane-1.sock", &config);
    ClientMsg::Spawn {
        cwd: Some(dir.path().to_path_buf()),
        size: win(),
        shell: Some(plain_shell()),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut sock)
    .unwrap();
    let original_id = match DaemonMsg::read(&mut sock).unwrap() {
        DaemonMsg::Spawned { pane_id } => pane_id,
        other => panic!("expected Spawned through the router, got {other:?}"),
    };
    ClientMsg::Input(b"echo rou''ted-history-kept\n".to_vec())
        .encode(&mut sock)
        .unwrap();
    read_until(&mut sock, "routed-history-kept");
    ClientMsg::Detach.encode(&mut sock).unwrap();
    drop(sock);
    let _ = hub_thread.join();

    // 2. Shut down the remote daemon cleanly so it persists the pane's scrollback
    //    snapshot, then wake via routed `Spawn { restore: Some(...) }`.
    shutdown(dir.path(), &config);

    let (mut wake, hub_thread) = routed(dir.path(), "pane-wake.sock", &config);
    ClientMsg::Spawn {
        cwd: Some(dir.path().to_path_buf()),
        size: win(),
        shell: Some(plain_shell()),
        owner: None,
        workspace: None,
        restore: Some(lyrel_core::daemon::protocol::RestoreFrom {
            pane_id: original_id,
            banner: Some("restored remote shell".into()),
        }),
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut wake)
    .unwrap();
    let woken_id = match DaemonMsg::read(&mut wake).unwrap() {
        DaemonMsg::Spawned { pane_id } => pane_id,
        other => panic!("expected Spawned on routed wake, got {other:?}"),
    };
    assert!(woken_id > 0);

    ClientMsg::Input(b"echo rou''ted-live-after\n".to_vec())
        .encode(&mut wake)
        .unwrap();
    let stream = read_until(&mut wake, "routed-live-after");
    let old_pos = stream
        .find("routed-history-kept")
        .expect("routed wake must restore saved history screen");
    let sep_pos = stream
        .find("── restored remote shell ──")
        .expect("routed wake must visually separate restored history from live shell");
    let new_pos = stream
        .find("routed-live-after")
        .expect("new live shell output must appear");
    assert!(
        old_pos < sep_pos && sep_pos < new_pos,
        "expected history < separator < live output, got: {stream:?}"
    );
    drop(wake);
    let _ = hub_thread.join();

    shutdown(dir.path(), &config);
}

#[test]
fn routed_pane_transports_kitty_file_image_with_verified_content_digest() {
    use lyrel_core::core::kitty_graphics::GraphicsUpdate;

    fn base64_encode(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let bits = (u32::from(chunk[0]) << 16)
                | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
                | u32::from(*chunk.get(2).unwrap_or(&0));
            out.push(DIGITS[((bits >> 18) & 63) as usize] as char);
            out.push(DIGITS[((bits >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                DIGITS[((bits >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                DIGITS[(bits & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    let dir = tempfile::TempDir::new().unwrap();
    let config = dir.path().join("remote-config");
    std::fs::create_dir_all(&config).unwrap();

    let remote_file = dir.path().join("routed-kitty-image.rgba");
    let rgba: [u8; 16] = [
        12, 34, 56, 255, 78, 90, 12, 255, 200, 100, 50, 255, 10, 20, 30, 255,
    ];
    std::fs::write(&remote_file, rgba).unwrap();

    let (mut sock, hub_thread) = routed(dir.path(), "pane-kitty.sock", &config);
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 64 << 20,
        decoded_bytes: 128 << 20,
        offers: true,
    }
    .encode(&mut sock)
    .unwrap();
    ClientMsg::Spawn {
        cwd: Some(dir.path().to_path_buf()),
        size: win(),
        shell: Some(plain_shell()),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut sock)
    .unwrap();
    let _pane_id = match DaemonMsg::read(&mut sock).unwrap() {
        DaemonMsg::Spawned { pane_id } => pane_id,
        other => panic!("expected Spawned through the router, got {other:?}"),
    };

    let encoded_path = base64_encode(remote_file.to_string_lossy().as_bytes());
    let shell_cmd = format!(
        "printf '\\033_Ga=T,i=91,p=91,t=f,f=32,s=2,v=2,S=16,q=2;{encoded_path}\\033\\\\ROUTED_KITTY_DONE\\n'\n"
    );
    ClientMsg::Input(shell_cmd.into_bytes())
        .encode(&mut sock)
        .unwrap();

    let deadline = Instant::now() + OUTPUT_TIMEOUT;
    let mut seen_text = String::new();
    let mut received_pixels: Option<Vec<u8>> = None;
    sock.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    while Instant::now() < deadline {
        match DaemonMsg::read(&mut sock) {
            Ok(DaemonMsg::GraphicsOffer { token, .. }) => {
                ClientMsg::GraphicsGrant {
                    token,
                    accepted: true,
                }
                .encode(&mut sock)
                .unwrap();
            }
            Ok(DaemonMsg::Graphics(frame)) => {
                if let GraphicsUpdate::Resource { image, .. } =
                    GraphicsUpdate::decode_frame_owned(frame.into_vec())
                        .expect("valid routed graphics frame")
                {
                    received_pixels = Some(image.to_rgba8().expect("decoded RGBA8 pixels"));
                }
            }
            Ok(DaemonMsg::Output(bytes)) | Ok(DaemonMsg::Snapshot(bytes)) => {
                seen_text.push_str(&String::from_utf8_lossy(&bytes));
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => panic!("routed stream died waiting for Kitty t=f image: {e}"),
        }
        if received_pixels.is_some() && seen_text.contains("ROUTED_KITTY_DONE") {
            break;
        }
    }
    assert_eq!(
        received_pixels.as_deref(),
        Some(rgba.as_slice()),
        "routed daemon must read t=f in its namespace and transmit exact pixels"
    );
    assert!(remote_file.exists(), "t=f must not delete regular files");

    ClientMsg::Detach.encode(&mut sock).unwrap();
    drop(sock);
    let _ = hub_thread.join();
    shutdown(dir.path(), &config);
}
