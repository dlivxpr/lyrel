use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::Client;
use lyrel_transport::{Endpoint, PUBLIC};
use lyrel_wire::file::{self, Baseline, Host, Reply, Target, Version};
use lyrel_wire::push::{
    CONTROL, Command as PushCommand, Control as PushControl, VERSION as PUSH_VERSION,
};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Launch, ManagedSsh, Process, Size, SshHost, Terminal,
};

const SIZE: Size = Size { cols: 72, rows: 8 };
const JOB: &str = "i=0; while [ $i -lt 24 ]; do printf 'history:%02d\\n' \"$i\"; i=$((i+1)); done; printf 'original:%s\\n' \"$$\"; while IFS= read -r line; do if [ \"$line\" = quit ]; then exit 0; fi; printf 'reply:%s:%s\\n' \"$$\" \"$line\"; done";

fn fixture() -> SshHost {
    let read = |key| std::env::var(format!("LYREL_TEST_SSH_{key}")).unwrap();
    SshHost {
        host: read("HOST"),
        port: read("PORT").parse().unwrap(),
        user: read("USER"),
        identity: PathBuf::from(read("IDENTITY")),
        known_hosts: PathBuf::from(read("KNOWN_HOSTS")),
        passphrase: None,
        password: None,
    }
}

fn ready(mut client: Client, text: &str) -> Client {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        client.update().unwrap();
        if client.text().contains(text) {
            return client;
        }
        assert!(
            Instant::now() < deadline,
            "missing {text:?} from {:?}",
            client.text()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[track_caller]
fn remote_shell(command: &str) {
    let host = fixture();
    let output = Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
        ])
        .arg(format!("UserKnownHostsFile={}", host.known_hosts.display()))
        .arg("-i")
        .arg(host.identity)
        .args([
            "-p",
            &host.port.to_string(),
            &format!("{}@{}", host.user, host.host),
            command,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "fixture command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "requires the isolated native SSH fixture and deployed matching Next binaries"]
fn managed_remote_retains_foreground_grid_history_and_control() {
    let read = |key| std::env::var(format!("LYREL_TEST_SSH_{key}")).unwrap();
    let remote = read("NEXT_BIN");
    let state = format!("{}/managed-{}", read("REMOTE_HOME"), uuid::Uuid::new_v4());
    assert!(remote.starts_with("/home/fixture/") && state.starts_with("/home/fixture/"));
    let remote_holder = format!("{}/lyrel-holder", remote.rsplit_once('/').unwrap().0);
    let start = || {
        remote_shell(&format!(
            "nohup '{remote}' '{state}' '{remote_holder}' </dev/null >'{state}.log' 2>&1 &"
        ))
    };
    let spec = ManagedSsh {
        host: fixture(),
        runtime: remote.clone(),
        state: state.clone(),
    };
    let dial = || {
        Client::connect_managed(
            std::path::Path::new(env!("CARGO_BIN_EXE_lyrel-runtime")),
            &spec,
        )
    };
    assert!(dial().is_err(), "missing Runtime must be reported");
    let incompatible = ManagedSsh {
        runtime: "/bin/echo".into(),
        ..spec.clone()
    };
    assert!(
        Client::connect_managed(
            Path::new(env!("CARGO_BIN_EXE_lyrel-runtime")),
            &incompatible
        )
        .is_err()
    );
    let await_managed = || {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match dial() {
                Ok(client) => return client,
                Err(error) => assert!(Instant::now() < deadline, "{error:#}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    start();
    let mut origin = await_managed();
    let ClientResponse::Opened(terminal) = origin
        .request(ClientRequest::Open(Launch {
            argv: vec!["/bin/sh".into(), "-c".into(), JOB.into()],
            cwd: None,
            size: SIZE,
        }))
        .unwrap()
    else {
        panic!("managed terminal didn't open")
    };
    origin.attach(terminal, SIZE).unwrap();
    let origin = ready(origin, "original:");
    let Process::Running { pid } = origin.screen().unwrap().process else {
        panic!("managed job unavailable")
    };
    let before = origin.rows().to_vec();
    let history = origin.screen().unwrap().history;
    let workdir = tempfile::tempdir().unwrap();
    let local_state = workdir.path().join("local-next");
    let mut local = LocalRuntime::start(&local_state);
    let mut local_client = local_client(&local_state);
    #[cfg(unix)]
    let local_command = vec!["/bin/sh".into(), "-c".into(), JOB.into()];
    #[cfg(windows)]
    let local_command = vec!["pwsh.exe".into(), "-NoProfile".into(), "-Command".into(), "while ($null -ne ($line = [Console]::ReadLine())) { [Console]::WriteLine(\"reply:$line\") }".into()];
    let ClientResponse::Opened(local_terminal) = local_client
        .request(ClientRequest::Open(Launch {
            argv: local_command,
            cwd: None,
            size: SIZE,
        }))
        .unwrap()
    else {
        panic!("other host terminal did not open")
    };
    local_client.attach(local_terminal, SIZE).unwrap();
    local_client.request(ClientRequest::TakeControl).unwrap();
    let mut transfer = await_managed();
    let transfer = std::thread::spawn(move || transfer.request(ClientRequest::Handover).unwrap());
    local_client
        .request(ClientRequest::Input(
            b"local-host-still-interactive\r".to_vec(),
        ))
        .unwrap();
    let mut local_client = ready(local_client, "local-host-still-interactive");
    assert!(matches!(
        transfer.join().unwrap(),
        ClientResponse::Transferred { .. }
    ));
    remote_shell(&format!(
        "while test -e '{state}/runtime-endpoint.json'; do sleep 0.02; done"
    ));
    start();
    let mut resumed = await_managed();
    resumed.attach(terminal, SIZE).unwrap();
    assert_eq!(resumed.screen().unwrap().process, Process::Running { pid });
    assert_eq!(resumed.rows(), before);
    assert_eq!(resumed.screen().unwrap().history, history);
    assert!(
        matches!(resumed.request(ClientRequest::History { before: history.end, limit: 30 }).unwrap(), ClientResponse::History { rows, .. } if !rows.is_empty())
    );
    assert!(
        resumed
            .request(ClientRequest::Input(b"observer\r".to_vec()))
            .is_err()
    );
    resumed.request(ClientRequest::TakeControl).unwrap();
    resumed
        .request(ClientRequest::Input(b"fresh\r".to_vec()))
        .unwrap();
    let mut resumed = ready(resumed, &format!("reply:{pid}:fresh"));
    resumed.request(ClientRequest::Shutdown).unwrap();
    local_client.request(ClientRequest::Shutdown).unwrap();
    local.wait();
}

struct LocalRuntime(Child);

impl LocalRuntime {
    fn start(state: &Path) -> Self {
        crate::ensure_sibling_binaries();
        Self(
            Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
                .arg(state)
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    fn wait(&mut self) {
        same_host_wait(|| {
            self.0.try_wait().unwrap().map(|status| {
                assert!(status.success(), "Runtime exited with {status}");
            })
        });
    }
}

impl Drop for LocalRuntime {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn same_host_wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(result) = f() {
            return result;
        }
        assert!(Instant::now() < deadline, "fixture did not become ready");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn local_client(state: &Path) -> Client {
    same_host_wait(|| Client::connect(state).ok())
}

fn bare_job(state: &Path) -> (Terminal, Client, String) {
    let mut client = local_client(state);
    let ClientResponse::Opened(terminal) = client
        .request(ClientRequest::OpenSsh {
            host: fixture(),
            launch: Launch {
                argv: vec!["/bin/sh".into(), "-c".into(), JOB.into()],
                cwd: None,
                size: SIZE,
            },
        })
        .unwrap()
    else {
        panic!("bare SSH terminal did not open")
    };
    client.attach(terminal, SIZE).unwrap();
    let mut client = ready(client, "original:");
    let text = client.text();
    let pid = text
        .lines()
        .find_map(|line| line.trim_end_matches('\0').trim().strip_prefix("original:"))
        .unwrap()
        .to_owned();
    assert_eq!(client.screen().unwrap().process, Process::SshConnected);
    client.request(ClientRequest::TakeControl).unwrap();
    (terminal, client, pid)
}

fn handover(state: &Path) {
    assert!(matches!(
        local_client(state)
            .request(ClientRequest::Handover)
            .unwrap(),
        ClientResponse::Transferred { .. }
    ));
    same_host_wait(|| (!state.join(lyrel_transport::PUSH_ENDPOINT).exists()).then_some(()));
}

#[test]
#[ignore = "requires the isolated native SSH fixture"]
fn bare_ssh_endpoints_defer_drain_disconnect_and_report_owner_loss() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("next");
    let mut first = LocalRuntime::start(&state);
    let (a, mut original, pid) = bare_job(&state);
    let source = Endpoint::push_runtime(&state).unwrap();
    handover(&state);
    let mut second = LocalRuntime::start(&state);
    let (b, mut replacement, pid_b) = bare_job(&state);
    assert_ne!(a, b);
    assert_ne!(pid, pid_b);
    let mut current = local_client(&state);
    let mut wrong = Endpoint::push_runtime(&state)
        .unwrap()
        .connect_push()
        .unwrap();
    wrong
        .send(
            CONTROL,
            &PushCommand::Request(ClientRequest::Attach {
                terminal: a,
                viewport: SIZE,
            }),
        )
        .unwrap();
    let (ch, payload) = wrong.receive().unwrap().unwrap();
    assert_eq!(ch, CONTROL);
    assert!(matches!(
        serde_json::from_slice::<PushControl>(payload).unwrap(),
        PushControl::Reply(ClientResponse::Error { .. }) | PushControl::Error { .. }
    ));
    let mut older = source.connect_push().unwrap();
    older
        .send(
            CONTROL,
            &PushCommand::Request(ClientRequest::Attach {
                terminal: b,
                viewport: SIZE,
            }),
        )
        .unwrap();
    let (ch, payload) = older.receive().unwrap().unwrap();
    assert_eq!(ch, CONTROL);
    assert!(matches!(
        serde_json::from_slice::<PushControl>(payload).unwrap(),
        PushControl::Reply(ClientResponse::Error { .. }) | PushControl::Error { .. }
    ));
    older
        .send(
            CONTROL,
            &PushCommand::Request(ClientRequest::File(lyrel_wire::file::Request::Read(
                lyrel_wire::file::Target {
                    host: lyrel_wire::file::Host::Runtime,
                    path: "/etc/os-release".into(),
                },
            ))),
        )
        .unwrap();
    let (ch, payload) = older.receive().unwrap().unwrap();
    assert_eq!(ch, CONTROL);
    assert!(matches!(
        serde_json::from_slice::<PushControl>(payload).unwrap(),
        PushControl::Reply(ClientResponse::Error { .. }) | PushControl::Error { .. }
    ));
    let mut reconnect = local_client(&state);
    reconnect.attach(a, SIZE).unwrap();
    assert!(!reconnect.screen().unwrap().controlling);
    assert!(
        reconnect
            .request(ClientRequest::Input(b"observer\r".to_vec()))
            .is_err()
    );
    let blocked_by = |terminal| {
        let host = fixture();
        ClientResponse::UpdateBlocked {
            terminals: vec![terminal],
            connections: vec![lyrel_wire::terminal::DrainingConnection {
                terminal,
                destination: format!("{}@{}:{}", host.user, host.host, host.port),
            }],
        }
    };
    assert_eq!(
        current.request(ClientRequest::Handover).unwrap(),
        blocked_by(a)
    );
    assert_eq!(
        current
            .request(ClientRequest::DisconnectDraining { terminals: vec![b] })
            .unwrap(),
        blocked_by(a)
    );
    original
        .request(ClientRequest::Input(b"deferred\r".to_vec()))
        .unwrap();
    let mut original = ready(original, &format!("reply:{pid}:deferred"));
    reconnect.request(ClientRequest::TakeControl).unwrap();
    assert!(
        original
            .request(ClientRequest::Input(b"stale\r".to_vec()))
            .is_err()
    );
    reconnect
        .request(ClientRequest::Input(b"same-job\r".to_vec()))
        .unwrap();
    let mut reconnect = ready(reconnect, &format!("reply:{pid}:same-job"));
    replacement
        .request(ClientRequest::Input(b"new-job\r".to_vec()))
        .unwrap();
    let mut replacement = ready(replacement, &format!("reply:{pid_b}:new-job"));
    reconnect
        .request(ClientRequest::Input(b"quit\r".to_vec()))
        .unwrap();
    first.wait();
    assert_eq!(
        current.request(ClientRequest::DrainingTerminals).unwrap(),
        ClientResponse::Listed(vec![])
    );
    handover(&state);
    let mut third = LocalRuntime::start(&state);
    let mut current = local_client(&state);
    assert_eq!(
        current.request(ClientRequest::Handover).unwrap(),
        blocked_by(b)
    );
    replacement
        .request(ClientRequest::Input(b"still-here\r".to_vec()))
        .unwrap();
    let _replacement = ready(replacement, &format!("reply:{pid_b}:still-here"));
    let (c, mut independent, pid_c) = bare_job(&state);
    assert_eq!(
        current
            .request(ClientRequest::DisconnectDraining { terminals: vec![b] })
            .unwrap(),
        ClientResponse::Done
    );
    independent
        .request(ClientRequest::Input(b"unaffected-by-disconnect\r".to_vec()))
        .unwrap();
    let _independent = ready(
        independent,
        &format!("reply:{pid_c}:unaffected-by-disconnect"),
    );
    handover(&state);
    second.wait();
    let mut fourth = LocalRuntime::start(&state);
    let mut current = local_client(&state);
    let mut returning = local_client(&state);
    returning.attach(c, SIZE).unwrap();
    third.0.kill().unwrap();
    third.0.wait().unwrap();
    returning.update().unwrap();
    assert_eq!(
        returning.screen().unwrap().process,
        Process::SshDisconnected { exit_code: None }
    );
    assert!(
        local_client(&state)
            .attach(c, SIZE)
            .unwrap_err()
            .to_string()
            .contains("disconnected")
    );
    assert_eq!(
        current.request(ClientRequest::Shutdown).unwrap(),
        ClientResponse::Done
    );
    fourth.wait();
}

fn file(client: &mut Client, request: file::Request) -> Reply {
    match client.request(ClientRequest::File(request)).unwrap() {
        ClientResponse::File(reply) => reply,
        response => panic!("unexpected document reply {response:?}"),
    }
}

fn save(client: &mut Client, target: &Target, baseline: Baseline, bytes: &[u8]) -> Reply {
    let id = uuid::Uuid::new_v4();
    client
        .begin_save(id, target.clone(), baseline, bytes.to_vec())
        .unwrap();
    let reply = client.finish_save().unwrap();
    if matches!(reply, Reply::Saved(_)) {
        assert_eq!(
            file(client, file::Request::Acknowledge { id }),
            Reply::Acknowledged
        );
    }
    reply
}

fn assert_remote(client: &mut Client, target: &Target, expected: &[u8]) {
    assert_eq!(
        file(client, file::Request::Read(target.clone())),
        Reply::Read {
            bytes: Some(expected.to_vec())
        }
    );
}

fn pause_next_sftp(dir: &str, id: uuid::Uuid) -> (String, String) {
    let paused = format!("{dir}/{id}-sftp-paused");
    let listening = format!("{dir}/{id}-sftp-listening");
    let resume = format!("{dir}/{id}-sftp-resume");
    // The test account has no existing SFTP processes. Only stop a single
    // new process of that account, and resume it even on fixture timeout.
    remote_shell(&format!(
        r#"nohup timeout 15 sh -c '
            uid=$(id -u)
            while pgrep -u "$uid" -x sftp-server >/dev/null; do sleep 0.02; done
            touch {listening}
            while :; do
                p=$(pgrep -u "$uid" -x sftp-server)
                case "$p" in
                    ""|*[!0-9]*) ;;
                    *) if kill -STOP "$p" 2>/dev/null; then break; fi ;;
                esac
                sleep 0.01
            done
            release() {{ kill -CONT "$p" 2>/dev/null || :; }}
            trap release EXIT HUP INT TERM
            touch {paused}
            while test ! -e {resume}; do sleep 0.02; done
        ' </dev/null >'{dir}/{id}-sftp-fault.log' 2>&1 &"#
    ));
    await_remote_marker(&listening);
    (paused, resume)
}

fn await_remote_marker(path: &str) {
    remote_shell(&format!(
        "timeout 5 sh -c 'while test ! -e {path}; do sleep 0.02; done'"
    ));
}

fn request_handover(state: &Path) -> std::thread::JoinHandle<ClientResponse> {
    let mut coordinator = local_client(state);
    std::thread::spawn(move || coordinator.request(ClientRequest::Handover).unwrap())
}

fn release_sftp_and_wait_for_handover(
    state: &Path,
    resume: &str,
    transfer: std::thread::JoinHandle<ClientResponse>,
) {
    assert!(!transfer.is_finished());
    remote_shell(&format!("touch '{resume}'"));
    assert!(matches!(
        transfer.join().unwrap(),
        ClientResponse::Transferred { .. }
    ));
    same_host_wait(|| (!state.join(lyrel_transport::PUSH_ENDPOINT).exists()).then_some(()));
}

#[test]
#[ignore = "requires the isolated native SSH fixture"]
fn desktop_writer_serializes_drafts_and_tracks_the_current_runtime() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("next");
    let mut source = LocalRuntime::start(&state);
    let mut current = local_client(&state);
    let dir = format!("/home/fixture/desktop-save-{}", uuid::Uuid::new_v4());
    remote_shell(&format!(
        "mkdir -m 700 '{dir}'; printf baseline > '{dir}/file'"
    ));
    let target = Target {
        host: Host::Bare(fixture()),
        path: format!("{dir}/file"),
    };
    let first = lyrel_client::FileWriter::new(state.clone(), target.host.clone());
    let second = lyrel_client::FileWriter::new(state.clone(), target.host.clone());
    let baseline = Baseline::Version(Version::of(b"baseline"));
    assert!(
        first
            .save(target.path.clone(), baseline, b"draft rejected", false)
            .is_err()
    );
    assert_eq!(
        first
            .save(target.path.clone(), baseline, b"first draft", true)
            .unwrap(),
        Reply::Saved(Version::of(b"first draft"))
    );
    assert_eq!(
        second
            .save(target.path.clone(), baseline, b"second draft", true)
            .unwrap(),
        Reply::Conflict
    );
    assert_remote(&mut current, &target, b"first draft");
    handover(&state);
    source.wait();
    let mut replacement = LocalRuntime::start(&state);
    let mut current = local_client(&state);
    let baseline = Baseline::Version(Version::of(b"first draft"));
    assert_eq!(
        second
            .save(target.path.clone(), baseline, b"after transfer", true)
            .unwrap(),
        Reply::Saved(Version::of(b"after transfer"))
    );
    assert_remote(&mut current, &target, b"after transfer");
    remote_shell(&format!("rm -r '{dir}'"));
    current.request(ClientRequest::Shutdown).unwrap();
    replacement.wait();
}

#[test]
#[ignore = "requires the isolated native SSH fixture"]
fn desktop_writer_rereads_after_losing_a_successful_save_reply() {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};

    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("next");
    let mut runtime = LocalRuntime::start(&state);
    let mut current = local_client(&state);
    let target = Target {
        host: Host::Bare(fixture()),
        path: format!("/home/fixture/desktop-reconcile-{}", uuid::Uuid::new_v4()),
    };
    remote_shell(&format!("printf baseline > '{}'", target.path));

    let real = Endpoint::push_runtime(&state).unwrap();
    let relay = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let bridge = Endpoint {
        address: relay.local_addr().unwrap(),
        key: real.key,
    };
    let client_state = temp.path().join(lyrel_transport::PUSH_ENDPOINT);
    std::fs::write(&client_state, serde_json::to_vec(&bridge).unwrap()).unwrap();
    let fixture = std::thread::spawn(move || {
        fn frame(source: &mut TcpStream, expected_channel: Option<u32>) -> Vec<u8> {
            use lyrel_wire::frame::{HEADER_LEN, decode_header};
            let mut header = [0; HEADER_LEN];
            source.read_exact(&mut header).unwrap();
            let mut envelope = header;
            if let Some(channel) = expected_channel {
                assert_eq!(
                    u32::from_le_bytes(header[6..10].try_into().unwrap()),
                    channel
                );
                envelope[6..10].fill(0);
            }
            let len = decode_header(envelope, PUSH_VERSION, PUBLIC).unwrap();
            let mut bytes = header.to_vec();
            bytes.resize(HEADER_LEN + len, 0);
            source.read_exact(&mut bytes[HEADER_LEN..]).unwrap();
            bytes
        }

        for lose_confirmation in [false, true] {
            let (mut client, _) = relay.accept().unwrap();
            let mut server = TcpStream::connect(real.address).unwrap();
            for stream in [&client, &server] {
                stream
                    .set_read_timeout(Some(Duration::from_secs(8)))
                    .unwrap();
            }
            for _ in 0..2 {
                server.write_all(&frame(&mut client, None)).unwrap();
                client.write_all(&frame(&mut server, None)).unwrap();
            }
            server
                .write_all(&frame(&mut client, Some(CONTROL)))
                .unwrap();
            let reply = frame(&mut server, Some(CONTROL));
            if lose_confirmation {
                // The Runtime has completed the write. Send no confirmation,
                // then let the client reconnect straight to the actual Runtime.
                let decoded: PushControl =
                    lyrel_wire::frame::decode_payload(&reply[lyrel_wire::frame::HEADER_LEN..])
                        .unwrap();
                assert!(matches!(
                    decoded,
                    PushControl::Reply(ClientResponse::File(Reply::Saved(_)))
                ));
                std::fs::write(&client_state, serde_json::to_vec(&real).unwrap()).unwrap();
            } else {
                client.write_all(&reply).unwrap();
            }
        }
    });
    let writer = lyrel_client::FileWriter::new(temp.path().to_path_buf(), target.host.clone());
    let bytes = b"confirmed by reread";
    assert_eq!(
        writer
            .save(
                target.path.clone(),
                Baseline::Version(Version::of(b"baseline")),
                bytes,
                true
            )
            .unwrap(),
        Reply::Saved(Version::of(bytes))
    );
    fixture.join().unwrap();
    assert_remote(&mut current, &target, bytes);
    remote_shell(&format!("rm '{}'", target.path));
    current.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

#[test]
#[ignore = "requires the isolated native SSH fixture"]
fn bare_sftp_policy_conflicts_and_reconciles_across_an_upgrade() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("next");
    let mut source = LocalRuntime::start(&state);
    let (terminal, mut job, pid) = bare_job(&state);
    let mut first = local_client(&state);
    let mut second = local_client(&state);
    let dir = format!("/home/fixture/bare-saves-{}", uuid::Uuid::new_v4());
    remote_shell(&format!(
        "mkdir -m 700 '{dir}'; cd '{dir}'; printf a123z > file; chmod 640 file; ln -s file link; ln file linked"
    ));
    let target_at = |name| Target {
        host: Host::Bare(fixture()),
        path: format!("{dir}/{name}"),
    };
    let target = target_at("file");
    let base = Baseline::Version(Version::of(b"a123z"));
    let disabled = ClientRequest::File(file::Request::Save {
        id: uuid::Uuid::new_v4(),
        target: target.clone(),
        baseline: base,
        bytes: b"draft".to_vec(),
    });
    assert!(
        first
            .request(disabled)
            .unwrap_err()
            .to_string()
            .contains("disabled")
    );
    assert!(
        matches!(file(&mut first, file::Request::SetSftpPolicy { host: fixture(), best_effort: true }), Reply::Policy { best_effort: true, disclosure } if disclosure.contains("independent remote writer"))
    );
    assert_remote(&mut first, &target, b"a123z");
    assert_remote(&mut second, &target, b"a123z");
    remote_shell(&format!(
        "cd '{dir}'; cp -p file timestamp; printf a999z > file; touch -r timestamp file"
    ));
    assert_eq!(
        save(&mut first, &target, base, b"same mtime draft"),
        Reply::Conflict
    );
    assert_remote(&mut second, &target, b"a999z");

    {
        let (winner, loser, winning_draft, losing_draft) = (
            &mut first,
            &mut second,
            b"first client's full draft\n".as_slice(),
            b"second client's full draft\n".as_slice(),
        );
        let base = Baseline::Version(Version::of(b"a999z"));
        assert_eq!(
            save(winner, &target_at("link"), base, winning_draft),
            Reply::Saved(Version::of(winning_draft))
        );
        assert_eq!(save(loser, &target, base, losing_draft), Reply::Conflict);
        assert_remote(loser, &target, winning_draft);
        assert_eq!(
            save(
                loser,
                &target_at("draft-a"),
                Baseline::Missing,
                losing_draft
            ),
            Reply::Saved(Version::of(losing_draft))
        );
        assert_remote(winner, &target_at("draft-a"), losing_draft);
    }
    remote_shell(&format!(
        "cd '{dir}'; test -L link; test \"$(stat -c '%a:%u:%g' file)\" = \"$(stat -c '%a:%u:%g' linked)\"; test \"$(cat linked)\" = a999z"
    ));
    let base = Baseline::Version(Version::of(b"first client's full draft\n"));
    let winning = b"second now wins\n";
    let losing = b"first retains its complete alternative\n";
    assert_eq!(
        save(&mut second, &target, base, winning),
        Reply::Saved(Version::of(winning))
    );
    assert_eq!(save(&mut first, &target, base, losing), Reply::Conflict);
    assert_eq!(
        save(&mut first, &target_at("draft-b"), Baseline::Missing, losing),
        Reply::Saved(Version::of(losing))
    );
    assert_remote(&mut second, &target, winning);
    assert_remote(&mut second, &target_at("draft-b"), losing);

    remote_shell(&format!(
        "cd '{dir}'; printf secret > unreadable; chmod 200 unreadable; ln -s nowhere broken"
    ));
    for name in ["unreadable", "broken"] {
        let result = first.request(ClientRequest::File(file::Request::Save {
            id: uuid::Uuid::new_v4(),
            target: target_at(name),
            baseline: Baseline::Version(Version::of(b"secret")),
            bytes: b"complete replacement".to_vec(),
        }));
        assert!(result.is_err());
    }
    assert_eq!(
        save(
            &mut first,
            &target_at("unreadable"),
            Baseline::Overwrite,
            b"explicitly written"
        ),
        Reply::Saved(Version::of(b"explicitly written"))
    );
    remote_shell(&format!(
        "cd '{dir}'; chmod 600 unreadable; test \"$(cat unreadable)\" = 'explicitly written'; test -L broken"
    ));

    let candidate = vec![b'x'; 800_000];
    let id = uuid::Uuid::new_v4();
    let (paused, resume) = pause_next_sftp(&dir, id);
    let mut saving = local_client(&state);
    saving
        .begin_save(
            id,
            target.clone(),
            Baseline::Version(Version::of(winning)),
            candidate.clone(),
        )
        .unwrap();
    same_host_wait(|| {
        std::fs::read_to_string(state.join("document-writer-v1.json"))
            .ok()
            .filter(|journal| journal.contains(&id.to_string()))
    });
    await_remote_marker(&paused);
    let transfer = request_handover(&state);
    job.request(ClientRequest::Input(b"while-sftp-paused\r".to_vec()))
        .unwrap();
    let mut job = ready(job, &format!("reply:{pid}:while-sftp-paused"));
    drop(saving);
    release_sftp_and_wait_for_handover(&state, &resume, transfer);
    let mut replacement = LocalRuntime::start(&state);
    let mut current = local_client(&state);
    assert_eq!(
        file(
            &mut current,
            file::Request::Reconcile {
                id,
                target: target.clone()
            }
        ),
        Reply::Saved(Version::of(&candidate))
    );
    assert_eq!(
        file(&mut current, file::Request::Acknowledge { id }),
        Reply::Acknowledged
    );
    assert_remote(&mut current, &target, &candidate);
    assert_remote(&mut job, &target, &candidate);
    job.request(ClientRequest::Input(b"after-save-transfer\r".to_vec()))
        .unwrap();
    let mut job = ready(job, &format!("reply:{pid}:after-save-transfer"));
    job.request(ClientRequest::Input(b"quit\r".to_vec()))
        .unwrap();
    source.wait();
    assert!(local_client(&state).attach(terminal, SIZE).is_err());
    let (_terminal, mut job, pid) = bare_job(&state);

    let other_id = uuid::Uuid::new_v4();
    let (paused, resume) = pause_next_sftp(&dir, other_id);
    let mut saving = local_client(&state);
    saving
        .begin_save(
            other_id,
            target.clone(),
            Baseline::Version(Version::of(&candidate)),
            b"complete unsaved draft\n".to_vec(),
        )
        .unwrap();
    same_host_wait(|| {
        std::fs::read_to_string(state.join("document-writer-v1.json"))
            .ok()
            .filter(|journal| journal.contains(&other_id.to_string()))
    });
    await_remote_marker(&paused);
    let transfer = request_handover(&state);
    drop(saving);
    release_sftp_and_wait_for_handover(&state, &resume, transfer);
    remote_shell(&format!(
        "test \"$(cat '{dir}/file')\" = 'complete unsaved draft'"
    ));
    remote_shell(&format!("printf outside > '{dir}/file'"));
    let mut latest = LocalRuntime::start(&state);
    let mut current = local_client(&state);
    assert_eq!(
        file(
            &mut current,
            file::Request::Reconcile {
                id: other_id,
                target: target.clone()
            }
        ),
        Reply::Conflict
    );
    assert_eq!(
        file(&mut current, file::Request::Acknowledge { id: other_id }),
        Reply::Acknowledged
    );
    assert_eq!(
        save(
            &mut current,
            &target_at("recovered"),
            Baseline::Missing,
            b"complete unsaved draft\n"
        ),
        Reply::Saved(Version::of(b"complete unsaved draft\n"))
    );
    assert_remote(&mut current, &target, b"outside");
    assert_remote(
        &mut current,
        &target_at("recovered"),
        b"complete unsaved draft\n",
    );
    job.request(ClientRequest::Input(b"after-conflict-transfer\r".to_vec()))
        .unwrap();
    let mut job = ready(job, &format!("reply:{pid}:after-conflict-transfer"));
    job.request(ClientRequest::Input(b"quit\r".to_vec()))
        .unwrap();
    replacement.wait();
    assert_eq!(
        save(
            &mut current,
            &target,
            Baseline::Version(Version::of(b"outside")),
            b"latest writer"
        ),
        Reply::Saved(Version::of(b"latest writer"))
    );
    assert_remote(&mut current, &target, b"latest writer");
    current.request(ClientRequest::Shutdown).unwrap();
    latest.wait();
}

#[test]
#[ignore = "requires the isolated native SSH fixture and deployed matching Next binaries"]
fn managed_save_reconciles_lost_confirmation_and_external_change_across_upgrades() {
    let runtime = std::env::var("LYREL_TEST_SSH_NEXT_BIN").unwrap();
    let home = std::env::var("LYREL_TEST_SSH_REMOTE_HOME").unwrap();
    assert!(runtime.starts_with("/home/fixture/") && home == "/home/fixture");
    let dir = format!("{home}/managed-saves-{}", uuid::Uuid::new_v4());
    let state = format!("{dir}/next");
    remote_shell(&format!(
        "mkdir -m 700 '{dir}'; printf before > '{dir}/file'"
    ));
    let spec = ManagedSsh {
        host: fixture(),
        runtime: runtime.clone(),
        state: state.clone(),
    };
    let start = || {
        remote_shell(&format!(
            "nohup '{runtime}' '{state}' </dev/null >'{dir}/runtime.log' 2>&1 &"
        ));
        remote_shell(&format!(
            "timeout 5 sh -c 'while test ! -e \"{state}/runtime-endpoint.json\"; do sleep 0.02; done'"
        ));
    };
    let dial =
        || Client::connect_managed(Path::new(env!("CARGO_BIN_EXE_lyrel-runtime")), &spec).unwrap();
    start();
    let target = Target {
        host: Host::Runtime,
        path: format!("{dir}/file"),
    };
    let mut original = b"before".to_vec();
    for conflict in [false, true] {
        let checkpoint = uuid::Uuid::new_v4();
        let locked = format!("{dir}/locked-{checkpoint}");
        let release = format!("{dir}/release-{checkpoint}");
        remote_shell(&format!(
            "nohup flock -x '{dir}/file' sh -c 'touch \"{locked}\"; timeout 12 sh -c \"while test ! -e {release}; do sleep 0.02; done\"' </dev/null >'{dir}/flock.log' 2>&1 &"
        ));
        remote_shell(&format!(
            "timeout 5 sh -c 'while test ! -e \"{locked}\"; do sleep 0.02; done'"
        ));
        let id = uuid::Uuid::new_v4();
        let candidate = format!("whole managed draft {checkpoint}\n").into_bytes();
        let mut submitting = dial();
        submitting
            .begin_save(
                id,
                target.clone(),
                Baseline::Version(Version::of(&original)),
                candidate.clone(),
            )
            .unwrap();
        remote_shell(&format!(
            "timeout 5 sh -c 'while ! grep -q {id} \"{state}/document-writer-v1.json\" 2>/dev/null; do sleep 0.02; done'"
        ));
        let mut coordinator = dial();
        let transfer =
            std::thread::spawn(move || coordinator.request(ClientRequest::Handover).unwrap());
        assert!(!transfer.is_finished());
        drop(submitting);
        remote_shell(&format!("touch '{release}'"));
        assert!(matches!(
            transfer.join().unwrap(),
            ClientResponse::Transferred { .. }
        ));
        remote_shell(&format!(
            "timeout 5 sh -c 'while test -e \"{state}/runtime-endpoint.json\"; do sleep 0.02; done'"
        ));
        if conflict {
            remote_shell(&format!("printf independent > '{dir}/file'"));
        }
        start();
        let mut current = dial();
        assert_eq!(
            file(
                &mut current,
                file::Request::Reconcile {
                    id,
                    target: target.clone()
                }
            ),
            if conflict {
                Reply::Conflict
            } else {
                Reply::Saved(Version::of(&candidate))
            }
        );
        assert_eq!(
            file(&mut current, file::Request::Acknowledge { id }),
            Reply::Acknowledged
        );
        original = if conflict {
            b"independent".to_vec()
        } else {
            candidate.clone()
        };
        assert_remote(&mut current, &target, &original);
        if conflict {
            let recovered = Target {
                host: Host::Runtime,
                path: format!("{dir}/recovered"),
            };
            assert_eq!(
                save(&mut current, &recovered, Baseline::Missing, &candidate),
                Reply::Saved(Version::of(&candidate))
            );
            assert_remote(&mut current, &recovered, &candidate);
        }
    }
    let mut current = dial();
    assert_eq!(
        save(
            &mut current,
            &target,
            Baseline::Version(Version::of(&original)),
            b"new writer"
        ),
        Reply::Saved(Version::of(b"new writer"))
    );
    assert_remote(&mut current, &target, b"new writer");
    current.request(ClientRequest::Shutdown).unwrap();
}

#[test]
#[ignore = "requires the isolated native SSH fixture and matching Next binaries"]
fn managed_forwarded_images_stream_and_reconnect() {
    use lyrel_client::{PushClient, PushNotice};
    use lyrel_wire::terminal::{ImageRef, ResourceContent};

    let remote_runtime = std::env::var("LYREL_TEST_SSH_NEXT_BIN").unwrap();
    let home = std::env::var("LYREL_TEST_SSH_REMOTE_HOME").unwrap();
    assert!(remote_runtime.starts_with("/home/fixture/") && home == "/home/fixture");
    let dir = format!("{home}/image-stream-{}", uuid::Uuid::new_v4());
    let state = format!("{dir}/next");
    remote_shell(&format!(
        "mkdir -m 700 '{dir}'; nohup '{remote_runtime}' '{state}' </dev/null >'{dir}/runtime.log' 2>&1 &"
    ));
    remote_shell(&format!(
        "timeout 5 sh -c 'until test -s \"{state}/runtime-endpoint.json\"; do sleep .02; done'"
    ));
    let spec = ManagedSsh {
        host: fixture(),
        runtime: remote_runtime,
        state,
    };
    let dial = || {
        PushClient::prefer_managed(Path::new(env!("CARGO_BIN_EXE_lyrel-runtime")), &spec)
            .unwrap()
            .unwrap()
    };
    let mut controller = dial();
    let job = r#"import base64, sys, tty
tty.setraw(0)
def image(value):
    pixels = bytes([value, 0, 0, 255]) * 128**2
    sys.stdout.write('\x1b[2J\x1b[2;1H\x1b_Ga=T,f=32,s=128,v=128,i=31,p=4,c=2,r=2,C=1,q=2;'+base64.b64encode(pixels).decode()+'\x1b\\\x1b[7;1Himage:'+str(value))
    sys.stdout.flush()
image(17)
for line in sys.stdin:
    if line.strip() == 'replace': image(71)
    else:
        sys.stdout.write('\x1b[8;1H' + line.strip())
        sys.stdout.flush()
"#;
    let ClientResponse::Opened(terminal) = controller
        .request(ClientRequest::Open(Launch {
            argv: vec!["/usr/bin/python3".into(), "-c".into(), job.into()],
            cwd: None,
            size: SIZE,
        }))
        .unwrap()
    else {
        panic!("missing foreground")
    };
    controller.attach(terminal, SIZE, None).unwrap();
    controller.request(ClientRequest::TakeControl).unwrap();
    let await_ref = |client: &mut PushClient, marker| -> ImageRef {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match client.next(Duration::from_millis(100)).unwrap() {
                Some(PushNotice::Display { .. }) => {
                    client.acknowledge_display().unwrap();
                    if client.text().contains(marker)
                        && let Some(image) = client.resources().images.first()
                    {
                        return *image;
                    }
                }
                Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
                _ => {}
            }
            assert!(
                Instant::now() < deadline,
                "missing image from forwarded Runtime"
            );
        }
    };
    let check = |client: &mut PushClient, image, channel| {
        assert!(client.start_image(image).unwrap());
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match client.next(Duration::from_millis(100)).unwrap() {
                Some(PushNotice::Image {
                    image: received,
                    outcome,
                }) => {
                    assert_eq!(received, image);
                    assert_eq!(
                        outcome.unwrap(),
                        ResourceContent::Pixels {
                            width: 128,
                            height: 128,
                            channels: 4,
                            bytes: [channel, 0, 0, 255].repeat(128 * 128)
                        }
                    );
                    return;
                }
                Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
                Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
                _ => {}
            }
            assert!(Instant::now() < deadline, "missing forwarded image payload");
        }
    };
    let first = await_ref(&mut controller, "image:17");
    controller.send_input(b"still-current\n".to_vec()).unwrap();
    assert_eq!(await_ref(&mut controller, "still-current"), first);
    #[cfg(target_os = "linux")]
    assert!(controller.offer_mapping(first).unwrap().is_none());
    check(&mut controller, first, 17);
    controller.send_input(b"replace\n".to_vec()).unwrap();
    let replacement = await_ref(&mut controller, "image:71");
    assert_eq!(replacement.resource, first.resource);
    assert_ne!(replacement.generation, first.generation);
    drop(controller);
    let mut reconnect = dial();
    reconnect.attach(terminal, SIZE, None).unwrap();
    assert_eq!(await_ref(&mut reconnect, "image:71"), replacement);
    check(&mut reconnect, replacement, 71);
    reconnect.request(ClientRequest::Shutdown).unwrap();
}
