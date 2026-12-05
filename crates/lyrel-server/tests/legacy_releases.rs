#![cfg(unix)]

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_core::client::legacy::LegacyEndpoint;
use lyrel_core::daemon::protocol::{ClientMsg, DaemonMsg, ShellSpec, WinSize};
use lyrel_core::daemon::transport::{self, Stream};

const WAIT: Duration = Duration::from_secs(5);
const SIZE: WinSize = WinSize {
    cols: 80,
    rows: 24,
    cell_w: 8,
    cell_h: 16,
};
const JOB: &str = r#"
import os, select, tty
from pathlib import Path
tty.setraw(0)
pid = os.getpid()
Path('legacy-job-pid').write_text(str(pid))
print(f'ORIGINAL {pid}\r', flush=True)
while op := os.read(0, 1):
    if op == b'q':
        os.write(1, b'\x1bP+q544e\x1b\\')
        got = b''
        while select.select([0], [], [], 0.25)[0]:
            got += os.read(0, 4096)
        Path('query-responses').open('ab').write(got)
        print(f'REPLIES {got.count(bytes([27]) + b"P")}\r', flush=True)
    else:
        print(f'INPUT {pid} {op.hex()}\r', flush=True)
"#;

struct Daemon(Child);

impl Daemon {
    fn start(binary: &Path, home: &Path, config: &Path) -> Self {
        std::fs::create_dir_all(config).unwrap();
        Self(
            Command::new(binary)
                .args(["--daemon", "--config-dir"])
                .arg(config)
                .env_clear()
                .env("HOME", home)
                .env("XDG_DATA_HOME", home.join("share"))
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

fn pane_socket(dir: &Path) -> Stream {
    let path = transport::socket_path_for(dir);
    let deadline = Instant::now() + WAIT;
    loop {
        match transport::connect_endpoint_at(&path) {
            Ok(stream) => {
                stream.set_read_timeout(Some(WAIT)).unwrap();
                return stream;
            }
            Err(e) if Instant::now() >= deadline => panic!("{}: {e}", path.display()),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn launch_job(dir: &Path, dialect: u32, python: &str) -> (u64, Stream) {
    let mut stream = pane_socket(dir);
    ClientMsg::Negotiate { protocol: dialect }
        .encode(&mut stream)
        .unwrap();
    assert!(
        matches!(DaemonMsg::read(&mut stream).unwrap(), DaemonMsg::Version(v) if v.protocol == dialect)
    );
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 0,
        decoded_bytes: 0,
        offers: false,
    }
    .encode(&mut stream)
    .unwrap();
    ClientMsg::Spawn {
        cwd: Some(dir.to_path_buf()),
        size: SIZE,
        shell: Some(ShellSpec {
            program: python.into(),
            args: vec!["-u".into(), "-c".into(), JOB.into()],
            args_are_lyrel_defaults: false,
        }),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut stream)
    .unwrap();
    match DaemonMsg::read(&mut stream).unwrap() {
        DaemonMsg::Spawned { pane_id } => (pane_id, stream),
        other => panic!("fixture failed to open the pane: {other:?}"),
    }
}

fn until(stream: &mut Stream, marker: &str) -> String {
    let mut text = Vec::new();
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        match DaemonMsg::read(stream).unwrap_or_else(|error| {
            panic!(
                "reading original pane until {marker:?}: {error}; received {:?}",
                String::from_utf8_lossy(&text)
            )
        }) {
            DaemonMsg::Output(bytes)
            | DaemonMsg::Snapshot(bytes)
            | DaemonMsg::OutputSeq { bytes, .. } => text.extend(bytes),
            DaemonMsg::ViewportCheckpoint(cp) => {
                text.extend(cp.segments.into_iter().flat_map(|seg| seg.bytes))
            }
            DaemonMsg::Error(message) => panic!("{message}"),
            DaemonMsg::Exited { code } => panic!("fixture exited with {code:?} before {marker}"),
            _ => (),
        }
        if text
            .windows(marker.len())
            .any(|bytes| bytes == marker.as_bytes())
        {
            return String::from_utf8_lossy(&text).into_owned();
        }
    }
    panic!(
        "did not receive {marker}: {:?}",
        String::from_utf8_lossy(&text)
    );
}

fn foreground_pid(receipt: &Path, deadline: Instant) -> u32 {
    loop {
        if let Ok(pid) = std::fs::read_to_string(receipt)
            && let Ok(pid) = pid.parse()
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "foreground did not write its PID to {}",
            receipt.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires the Next CLI and isolated Unix endpoints"]
fn incompatible_endpoint_never_starts_a_replacement() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;

    let home = tempfile::tempdir().unwrap();
    let old_dir = home.path().join(".config/lyrel");
    let next_dir = home.path().join(".config/lyrel-next-v1");
    std::fs::create_dir_all(&old_dir).unwrap();
    let socket = transport::socket_path_for(&old_dir);
    let listener = UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let peer = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        assert!(matches!(
            ClientMsg::read(&mut stream).unwrap(),
            ClientMsg::Version
        ));
        let mut version = lyrel_core::daemon::protocol::DaemonVersion::current();
        version.protocol = 99;
        DaemonMsg::Version(version).encode(&mut stream).unwrap();
    });
    let output = Command::new(std::env::var_os("LYREL_NEXT_CLI").unwrap())
        .env_clear()
        .env("HOME", home.path())
        .args(["legacy", "open", "1"])
        .output()
        .unwrap();
    peer.join().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("legacy Pane 99"));
    assert!(!next_dir.exists());
    assert!(socket.exists());
    assert!(!old_dir.join("daemon.pid").exists());
}

struct NextRuntime {
    process: Daemon,
    client: PathBuf,
    state: PathBuf,
}

impl Drop for NextRuntime {
    fn drop(&mut self) {
        if self
            .process
            .0
            .try_wait()
            .is_ok_and(|status| status.is_none())
        {
            let _ = Command::new(&self.client)
                .arg(&self.state)
                .arg("shutdown")
                .output();
            let deadline = Instant::now() + WAIT;
            while Instant::now() < deadline
                && self
                    .process
                    .0
                    .try_wait()
                    .is_ok_and(|status| status.is_none())
            {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn start_next_job(cli_dir: &Path, home: &Path, old_pid: u32, python: &str) -> NextRuntime {
    let state = home.join("next-runtime-v1");
    let mut runtime = NextRuntime {
        process: Daemon(
            Command::new(cli_dir.join("lyrel-runtime"))
                .arg(&state)
                .arg(cli_dir.join("lyrel-holder"))
                .env_clear()
                .env("HOME", home)
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        ),
        client: cli_dir.join("lyrel-client"),
        state,
    };
    let state = &runtime.state;
    let client = &runtime.client;
    let deadline = Instant::now() + WAIT;
    loop {
        let output = Command::new(&client)
            .arg(&state)
            .arg("list")
            .output()
            .unwrap();
        if output.status.success() {
            break;
        }
        assert!(
            runtime.process.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "Next runtime did not become ready: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let receipt = home.join("next-job-pid");
    let opened = Command::new(&client).arg(&state)
        .args(["open", python, "-c", "import os,sys,time; from pathlib import Path; Path(sys.argv[1]).write_text(str(os.getpid())); print('NEXT', os.getpid(), flush=True); time.sleep(10)"])
        .arg(&receipt).output().unwrap();
    assert!(
        opened.status.success(),
        "{}",
        String::from_utf8_lossy(&opened.stderr)
    );
    let terminal = String::from_utf8(opened.stdout).unwrap();
    let next_pid = foreground_pid(&receipt, deadline);
    assert_ne!(next_pid, old_pid);
    let output = loop {
        let output = Command::new(&client)
            .arg(&state)
            .arg("attach")
            .arg(terminal.trim())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        if output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains(&format!("NEXT {next_pid}"))
        {
            break output;
        }
        assert!(
            Instant::now() < deadline,
            "Next client did not show the foreground: {output:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(String::from_utf8_lossy(&output.stdout).contains("Read-only"));
    runtime
}

#[test]
#[ignore = "requires genuine v0.5.x release executables and the Next CLI"]
fn released_legacy_sessions_survive_beside_next() {
    let artifact_dir = PathBuf::from(std::env::var_os("LYREL_LEGACY_RELEASES").unwrap());
    let cli = PathBuf::from(std::env::var_os("LYREL_NEXT_CLI").unwrap());
    let python = std::env::var("LYREL_LEGACY_PYTHON").unwrap_or_else(|_| "/usr/bin/python3".into());
    for (tag, pane_version, control_version) in [
        ("v0.5.0", 20, 24),
        ("v0.5.2", 20, 25),
        ("v0.5.4", 21, 29),
        ("v0.5.6", 21, 32),
    ] {
        eprintln!("{tag}: opening released Pane {pane_version}/Control {control_version}");
        let home = tempfile::tempdir().unwrap();
        let old_dir = home.path().join(".config/lyrel");
        let new_dir = home.path().join(".config/lyrel-next-v1");
        #[cfg(target_os = "linux")]
        let binary = artifact_dir
            .join(tag)
            .join("lyrel-server-linux-x86_64-musl");
        #[cfg(target_os = "macos")]
        let (bundle, binary) = {
            let unpacked = home.path().join("old-desktop");
            let zip = artifact_dir
                .join(tag)
                .join(format!("lyrel-{}-macos-arm64.zip", &tag[1..]));
            assert!(
                Command::new("/usr/bin/ditto")
                    .args(["-x", "-k"])
                    .arg(zip)
                    .arg(&unpacked)
                    .status()
                    .unwrap()
                    .success()
            );
            let bundle = unpacked.join("lyrel.app");
            let binary = bundle.join("Contents/MacOS/lyrel-app");
            (bundle, binary)
        };
        let missing = LegacyEndpoint::at(old_dir.clone()).unwrap();
        assert_eq!(
            missing.connect().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(!old_dir.exists() && !new_dir.exists());

        let mut old = Daemon::start(&binary, home.path(), &old_dir);
        let (pane, mut controller) = launch_job(&old_dir, pane_version, &python);
        let pid = foreground_pid(&old_dir.join("legacy-job-pid"), Instant::now() + WAIT);
        let identity = format!("ORIGINAL {pid}");
        until(&mut controller, &format!("{identity}\r"));
        ClientMsg::Input(b"q".to_vec())
            .encode(&mut controller)
            .unwrap();
        until(&mut controller, "REPLIES 1");
        #[cfg(target_os = "macos")]
        std::fs::remove_dir_all(&bundle).unwrap();
        let daemon = missing.connect().unwrap();
        assert_eq!(
            (daemon.version().protocol, daemon.control_version()),
            (pane_version, control_version)
        );
        let control_path = lyrel_core::lyrel_protocol::daemon::control_endpoint::socket_path_in(
            &old_dir,
            &[std::env::temp_dir()],
        )
        .unwrap();
        let mut hello = lyrel_core::client::ControlHello::host_rpc("legacy-fixture", "fixture");
        hello.control_version = control_version;
        let control = lyrel_core::client::ControlClient::connect_at(&control_path, &hello).unwrap();
        control
            .request(lyrel_core::client::ControlRequest::WorkspaceCreate {
                name: Some("Legacy fixture workspace".into()),
                workspace: None,
            })
            .unwrap();
        let original_workspace = std::fs::read(old_dir.join("machine.json")).unwrap();
        assert!(
            daemon
                .panes()
                .unwrap()
                .iter()
                .any(|info| info.pane_id == pane)
        );
        let capture = Command::new(&cli)
            .env_clear()
            .env("HOME", home.path())
            .args(["--json", "legacy", "open", &pane.to_string()])
            .output()
            .unwrap();
        assert!(
            capture.status.success(),
            "{}",
            String::from_utf8_lossy(&capture.stderr)
        );
        let capture: serde_json::Value = serde_json::from_slice(&capture.stdout).unwrap();
        assert_eq!(capture["role"], "observer");
        assert!(capture["text"].as_str().unwrap().contains(&identity));
        assert!(capture["retained"]["end"].as_u64().unwrap() > 0);
        let backup = std::fs::read_dir(&new_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let backup = std::fs::read(backup.join("machine.json")).unwrap();
        assert_eq!(backup, original_workspace);
        assert_eq!(
            std::fs::read(old_dir.join("machine.json")).unwrap(),
            original_workspace
        );
        let mut observer = daemon.observe(pane, SIZE).unwrap();
        until(&mut observer, &identity);
        ClientMsg::Input(b"x".to_vec())
            .encode(&mut observer)
            .unwrap();
        while !matches!(DaemonMsg::read(&mut observer).unwrap(), DaemonMsg::Error(_)) {}
        let mut owner = if daemon.has_in_place_takeover() {
            ClientMsg::TakeControl {
                allow_remote_clipboard_write: false,
            }
            .encode(&mut observer)
            .unwrap();
            while !matches!(
                DaemonMsg::read(&mut observer).unwrap(),
                DaemonMsg::ControlRole {
                    controlling: true,
                    ..
                }
            ) {}
            observer
        } else {
            daemon.take_control(pane, SIZE).unwrap()
        };
        ClientMsg::Input(b"z".to_vec()).encode(&mut owner).unwrap();
        let responded = until(&mut owner, &format!("INPUT {pid} 7a"));
        assert!(!responded.contains(&format!("INPUT {pid} 78")));
        ClientMsg::Input(b"q".to_vec()).encode(&mut owner).unwrap();
        until(&mut owner, "REPLIES 1");
        let replies = std::fs::read(old_dir.join("query-responses")).unwrap();
        assert_eq!(
            replies
                .windows(2)
                .filter(|bytes| *bytes == b"\x1bP")
                .count(),
            2
        );

        let _next = start_next_job(cli.parent().unwrap(), home.path(), pid, &python);
        ClientMsg::Input(b"y".to_vec()).encode(&mut owner).unwrap();
        until(&mut owner, &format!("INPUT {pid} 79"));
        assert!(old.0.try_wait().unwrap().is_none());
        eprintln!(
            "{tag}: Pane {pane_version}/Control {control_version}; observer, replay, input, query ownership, missing endpoints and separate Next job passed"
        );
    }
}
