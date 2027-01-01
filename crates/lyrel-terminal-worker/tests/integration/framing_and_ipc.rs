use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lyrel_terminal_worker::client::{ClientError, IncomingFrame, WorkerClient};
use lyrel_terminal_worker::framing::{
    ControlMessage, FrameError, FrameKind, PtyBinaryFrame, decode_control, decode_pty_binary,
    encode_frame, encode_pty_binary, read_frame, verify_secret_constant_time,
};
use lyrel_terminal_worker::ipc::{
    LINUX_MAX_UNIX_SOCKET_PATH_BYTES, MACOS_MAX_UNIX_SOCKET_PATH_BYTES, UnixDirMeta, UnixDirProbe,
    UnixDirProbeError, resolve_unix_worker_socket_path, short_home_hash, windows_worker_pipe_name,
};
use lyrel_terminal_worker::server::{ServeConfig, run_worker_server};
use lyrel_terminal_worker::{MAX_FRAME_BYTES, TERMINAL_WORKER_PROTOCOL_VERSION};

#[test]
fn frame_wire_layout_and_pty_binary_round_trip() {
    let pty = PtyBinaryFrame {
        terminal_slot: 7,
        revision: 0x0102_0304_0506_0708,
        data: b"hello pty\r\n".to_vec(),
    };
    let payload = encode_pty_binary(&pty);
    assert_eq!(&payload[0..4], &7u32.to_be_bytes());
    assert_eq!(&payload[4..12], &0x0102_0304_0506_0708u64.to_be_bytes());
    assert_eq!(&payload[12..], b"hello pty\r\n");

    let wire = encode_frame(FrameKind::PtyBinary, &payload).expect("encode frame");
    assert_eq!(&wire[0..4], &(payload.len() as u32).to_be_bytes());
    assert_eq!(wire[4], 0x02);

    let decoded_raw = read_frame(&mut Cursor::new(wire)).expect("read frame");
    assert_eq!(decoded_raw.kind, FrameKind::PtyBinary);
    assert_eq!(
        decode_pty_binary(&decoded_raw.payload).expect("decode pty"),
        pty
    );
}

#[test]
fn frozen_control_envelope_round_trip() {
    let messages = vec![
        ControlMessage::Hello {
            secret: "abc123".to_owned(),
            protocol_version: 1,
        },
        ControlMessage::HelloAck {
            pid: 4242,
            protocol_version: 1,
        },
        ControlMessage::ListTerminals,
        ControlMessage::Shutdown {
            reason: Some("upgrade".to_owned()),
        },
        ControlMessage::SetTitle {
            terminal_id: "term-1".to_owned(),
            title: "Build".to_owned(),
        },
    ];
    for msg in messages {
        let json = serde_json::to_vec(&msg).expect("serialize");
        let wire = encode_frame(FrameKind::Control, &json).expect("encode");
        assert_eq!(wire[4], 0x01);
        let raw = read_frame(&mut Cursor::new(wire)).expect("read");
        assert_eq!(raw.kind, FrameKind::Control);
        assert_eq!(decode_control(&raw.payload).expect("decode"), msg);
    }

    // Verify exact frozen JSON type tags.
    let hello_json: serde_json::Value = serde_json::to_value(ControlMessage::Hello {
        secret: "s".to_owned(),
        protocol_version: 1,
    })
    .unwrap();
    assert_eq!(hello_json["type"], "hello");
    assert_eq!(hello_json["protocolVersion"], 1);
    let ack_json: serde_json::Value = serde_json::to_value(ControlMessage::HelloAck {
        pid: 9,
        protocol_version: 1,
    })
    .unwrap();
    assert_eq!(ack_json["type"], "helloAck");
    let list_json: serde_json::Value = serde_json::to_value(ControlMessage::ListTerminals).unwrap();
    assert_eq!(list_json["type"], "listTerminals");
    let shutdown_json: serde_json::Value =
        serde_json::to_value(ControlMessage::Shutdown { reason: None }).unwrap();
    assert_eq!(shutdown_json["type"], "shutdown");
    let title_json: serde_json::Value = serde_json::to_value(ControlMessage::SetTitle {
        terminal_id: "t1".to_owned(),
        title: "shell".to_owned(),
    })
    .unwrap();
    assert_eq!(title_json["type"], "setTitle");
    assert_eq!(title_json["terminalId"], "t1");
}

#[test]
fn frame_decoder_rejects_oversize_unknown_kind_and_truncated_pty() {
    let mut oversize = Vec::new();
    oversize.extend_from_slice(&((MAX_FRAME_BYTES as u32) + 1).to_be_bytes());
    oversize.push(0x01);
    match read_frame(&mut Cursor::new(oversize)) {
        Err(FrameError::FrameTooLarge { len, limit }) => {
            assert_eq!(len, MAX_FRAME_BYTES + 1);
            assert_eq!(limit, MAX_FRAME_BYTES);
        }
        other => panic!("expected FrameTooLarge, got {other:?}"),
    }

    let mut unknown = Vec::new();
    unknown.extend_from_slice(&0u32.to_be_bytes());
    unknown.push(0x99);
    assert!(matches!(
        read_frame(&mut Cursor::new(unknown)),
        Err(FrameError::UnknownKind(0x99))
    ));

    assert!(matches!(
        decode_pty_binary(&[0u8; 11]),
        Err(FrameError::TruncatedPtyPayload(11))
    ));
}

#[test]
fn constant_time_secret_verification() {
    assert!(verify_secret_constant_time("deadbeef0123", "deadbeef0123"));
    assert!(!verify_secret_constant_time("deadbeef0123", "deadbeef0124"));
    assert!(!verify_secret_constant_time("deadbeef0123", "deadbeef"));
    assert!(!verify_secret_constant_time("", "a"));
    assert!(verify_secret_constant_time("", ""));
}

struct FakeDirProbe {
    uid: u32,
    entries: std::collections::BTreeMap<PathBuf, Result<UnixDirMeta, UnixDirProbeError>>,
    creatable: std::collections::BTreeMap<PathBuf, Result<(), UnixDirProbeError>>,
    created: std::cell::RefCell<Vec<PathBuf>>,
}

impl FakeDirProbe {
    fn new(uid: u32) -> Self {
        Self {
            uid,
            entries: std::collections::BTreeMap::new(),
            creatable: std::collections::BTreeMap::new(),
            created: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl UnixDirProbe for FakeDirProbe {
    fn lstat(&self, dir: &Path) -> Result<UnixDirMeta, UnixDirProbeError> {
        if self.created.borrow().iter().any(|p| p == dir) {
            return Ok(UnixDirMeta {
                is_symlink: false,
                is_dir: true,
                uid: self.uid,
                mode: 0o040_700,
            });
        }
        self.entries
            .get(dir)
            .cloned()
            .unwrap_or(Err(UnixDirProbeError::NotFound))
    }

    fn create_dir_0700(&self, dir: &Path) -> Result<(), UnixDirProbeError> {
        if let Some(Err(e)) = self.creatable.get(dir) {
            return Err(e.clone());
        }
        self.created.borrow_mut().push(dir.to_path_buf());
        Ok(())
    }
}

#[test]
fn unix_uds_3_candidate_fallback_honors_budget_and_never_chmods() {
    let uid = 501;
    let sock_name = "tw-1234-abcdef.sock";

    // Candidate 1 exceeds macOS 103B budget -> falls back to candidate 2 ($TMPDIR/lyrel-<uid>).
    let long_home = PathBuf::from(format!("/Users/developer/{}", "a".repeat(80)));
    let tmpdir = PathBuf::from("/var/tmp");
    let probe = FakeDirProbe::new(uid);
    let (dir, sock) = resolve_unix_worker_socket_path(
        &long_home,
        Some(&tmpdir),
        uid,
        sock_name,
        MACOS_MAX_UNIX_SOCKET_PATH_BYTES,
        &probe,
    )
    .expect("should fall back to TMPDIR");
    assert_eq!(dir, PathBuf::from("/var/tmp/lyrel-501"));
    assert!(sock.to_string_lossy().len() <= MACOS_MAX_UNIX_SOCKET_PATH_BYTES);

    // Candidate 1 is symlink, candidate 2 is mode 0755 (never chmod!) -> falls back to /tmp/lyrel-<uid>.
    let home = PathBuf::from("/home/u");
    let mut probe2 = FakeDirProbe::new(uid);
    probe2.entries.insert(
        home.join("terminal-worker/sock"),
        Ok(UnixDirMeta {
            is_symlink: true,
            is_dir: true,
            uid,
            mode: 0o700,
        }),
    );
    probe2.entries.insert(
        PathBuf::from("/var/tmp/lyrel-501"),
        Ok(UnixDirMeta {
            is_symlink: false,
            is_dir: true,
            uid,
            mode: 0o755,
        }),
    );
    let (dir2, sock2) = resolve_unix_worker_socket_path(
        &home,
        Some(&tmpdir),
        uid,
        sock_name,
        LINUX_MAX_UNIX_SOCKET_PATH_BYTES,
        &probe2,
    )
    .expect("should fall back to /tmp/lyrel-<uid>");
    assert_eq!(dir2, PathBuf::from("/tmp/lyrel-501"));
    assert!(sock2.to_string_lossy().len() <= LINUX_MAX_UNIX_SOCKET_PATH_BYTES);

    // Candidate 1 has wrong uid, candidate 2 fails with network-fs error -> falls back to /tmp/lyrel-<uid>.
    let mut probe3 = FakeDirProbe::new(uid);
    probe3.entries.insert(
        home.join("terminal-worker/sock"),
        Ok(UnixDirMeta {
            is_symlink: false,
            is_dir: true,
            uid: 0,
            mode: 0o700,
        }),
    );
    probe3.entries.insert(
        PathBuf::from("/var/tmp/lyrel-501"),
        Err(UnixDirProbeError::FallbackEligible("ENOTSUP".to_owned())),
    );
    let (dir3, _) = resolve_unix_worker_socket_path(
        &home,
        Some(&tmpdir),
        uid,
        sock_name,
        LINUX_MAX_UNIX_SOCKET_PATH_BYTES,
        &probe3,
    )
    .expect("should fall back on wrong uid and network fs");
    assert_eq!(dir3, PathBuf::from("/tmp/lyrel-501"));
}

#[test]
fn windows_pipe_name_format_and_owner_only_dacl() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hash = short_home_hash(dir.path());
    assert_eq!(hash.len(), 16);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));

    let pipe = windows_worker_pipe_name(dir.path(), 4242, "rec-001").expect("pipe name");
    assert_eq!(pipe, format!(r"\\.\pipe\lyrel-tw-{hash}-4242-rec-001"));

    #[cfg(windows)]
    {
        use lyrel_terminal_worker::ipc::IpcListener;

        let listener = IpcListener::bind_for_worker(dir.path(), std::process::id(), "dacl-test-1")
            .expect("bind worker pipe");
        let sddl = listener
            .verify_owner_only_security()
            .expect("query DACL SDDL");
        let user_sid = lyrel_terminal_worker::win_security::current_user_sid_string()
            .expect("current user sid");
        assert!(
            sddl.contains(&user_sid),
            "expected owner SID {user_sid} in pipe DACL SDDL: {sddl}"
        );
        assert!(
            !sddl.contains(";;;WD)") && !sddl.contains(";;;AU)"),
            "pipe DACL must not grant Everyone/Authenticated Users: {sddl}"
        );
        assert!(sddl.starts_with("D:"), "unexpected SDDL format: {sddl}");
    }
}

#[test]
fn server_enforces_secret_handshake_and_hello_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().to_path_buf();
    let record_id = "handshake-test-01".to_owned();

    let mut cfg = ServeConfig::new(home.clone(), record_id.clone());
    cfg.hello_timeout = Duration::from_millis(250);
    cfg.first_connect_timeout = Duration::from_secs(10);
    cfg.orphan_sweep_interval = Duration::from_millis(50);

    let handle = thread::spawn(move || run_worker_server(cfg));

    // Wait for `<pid>.json` to appear with socketPath + secret.
    let deadline = Instant::now() + Duration::from_secs(5);
    let rec = loop {
        if let Ok(Some(r)) =
            lyrel_terminal_worker::records::read_active_record(&home, std::process::id())
            && r.record_id == record_id
        {
            break r;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for active record"
        );
        thread::sleep(Duration::from_millis(15));
    };

    // 1. Wrong secret is rejected with `unauthorized`.
    match WorkerClient::connect_and_hello(
        &rec.socket_path,
        "wrong-secret",
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(2),
    ) {
        Err(ClientError::Remote { code, .. }) => assert_eq!(code, "unauthorized"),
        Ok(_) => panic!("wrong secret must not authenticate"),
        Err(other) => panic!("expected unauthorized remote error, got {other}"),
    }

    // 2. Idle connection without `hello` times out within HELLO_TIMEOUT (250ms override).
    let mut idle =
        WorkerClient::connect_raw(&rec.socket_path, Duration::from_secs(2)).expect("raw connect");
    idle.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let started = Instant::now();
    let res = idle.read_next();
    assert!(
        res.is_err(),
        "idle client must be closed after hello timeout"
    );
    assert!(started.elapsed() < Duration::from_secs(2));

    // 3. Valid secret authenticates, answers `listTerminals`, and shuts down cleanly.
    let (mut client, ack) = WorkerClient::connect_and_hello(
        &rec.socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(2),
    )
    .expect("valid hello");
    assert_eq!(ack.pid, std::process::id());
    assert_eq!(ack.protocol_version, TERMINAL_WORKER_PROTOCOL_VERSION);

    assert!(client.list_terminals().expect("list").is_empty());

    // Non-hello control message before auth is rejected too.
    let mut unauth =
        WorkerClient::connect_raw(&rec.socket_path, Duration::from_secs(2)).expect("raw connect");
    unauth.send_control(&ControlMessage::ListTerminals).unwrap();
    match unauth.read_next().expect("expect error frame") {
        IncomingFrame::Control(ControlMessage::Error { code, .. }) => {
            assert_eq!(code, "unauthorized");
        }
        other => panic!("expected unauthorized error, got {other:?}"),
    }

    client.shutdown(Some("test_done")).expect("shutdown");
    handle
        .join()
        .expect("server thread join")
        .expect("server exit ok");
}
