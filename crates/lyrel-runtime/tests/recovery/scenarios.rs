use super::*;
use lyrel_transport::{Endpoint, PRIVATE, Wire};
use lyrel_wire::holder::VERSION;
use lyrel_wire::holder::{Event, Position, Request, Response, TRANSFER_FILE, Writer};
use lyrel_wire::terminal::{HistoryRange, Precision, Terminal};
use lyrel_wire::terminal::{RecoveryReason, WriteOutcome};

#[cfg(unix)]
#[path = "holder_recovery.rs"]
mod holder_recovery;

#[test]
#[ignore = "requires independently built N and N+1 candidate packages"]
fn adjacent_n1_to_n_reads_newer_artifact_and_claims_live_holder() {
    let package = |name| std::path::PathBuf::from(std::env::var_os(name).unwrap());
    let start_candidate = |package: &Path, state: &Path| {
        Runtime(
            Command::new(package.join(format!("lyrel-runtime{}", std::env::consts::EXE_SUFFIX)))
                .arg(state)
                .arg(package.join(format!("lyrel-holder{}", std::env::consts::EXE_SUFFIX)))
                .env("LYREL_RUNTIME_EVENT_BYTES", "8192")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    for planned in [false, true] {
        let state = fixture_state();
        let mut source = start_candidate(&package("LYREL_ROLLBACK_N1"), state.path());
        let mut client = await_client(state.path());
        let ClientResponse::Opened(terminal) = client
            .request(ClientRequest::OpenWithDiskHistory(Launch {
                argv: print_more(),
                cwd: None,
                size: SIZE,
            }))
            .unwrap()
        else {
            panic!("disk history terminal failed to open")
        };
        client.attach(terminal, SIZE).unwrap();
        client.request(ClientRequest::TakeControl).unwrap();
        send(&mut client, "small");
        await_text(&mut client, "done:small");
        let original = client.screen().unwrap().clone();
        assert!(original.retained_output.unwrap().first > 0);
        let rows = client.rows().to_vec();
        let checkpoint = state
            .path()
            .join(format!("terminal-checkpoint-{}-v1.json", terminal.id));
        let deadline = Instant::now() + Duration::from_secs(5);
        let bytes = loop {
            if let Ok(bytes) = std::fs::read(&checkpoint) {
                let prefix: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(prefix["version"], 2);
                if prefix["through"]["next_needed"].as_u64().unwrap()
                    >= original.retained_output.unwrap().end
                {
                    break bytes;
                }
            }
            assert!(
                Instant::now() < deadline,
                "N+1 did not persist its complete prefix"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        if let Some(dir) = std::env::var_os("LYREL_ROLLBACK_EVIDENCE") {
            std::fs::write(
                Path::new(&dir).join(format!("N+1-to-N-planned-{planned}.json")),
                bytes,
            )
            .unwrap();
        }
        if planned {
            assert!(matches!(
                client.request(ClientRequest::Handover).unwrap(),
                ClientResponse::Transferred { .. }
            ));
            source.wait();
        } else {
            stop(&mut source);
        }
        drop(client);
        let mut target = start_candidate(&package("LYREL_ROLLBACK_N"), state.path());
        let mut client = await_client(state.path());
        client.attach(terminal, SIZE).unwrap();
        let restored = client.screen().unwrap();
        let Process::Running { pid } = original.process else {
            panic!("no original process")
        };
        assert_eq!(restored.process, original.process);
        assert_eq!(restored.precision, Precision::Exact);
        assert_eq!(
            (restored.cursor, restored.history),
            (original.cursor, original.history)
        );
        let project = |mut rows: Vec<lyrel_wire::terminal::Row>| {
            for row in &mut rows {
                for cell in row.runs.iter_mut().flat_map(|run| &mut run.cells) {
                    if cell == "\0" {
                        cell.replace_range(.., " ");
                    }
                }
            }
            rows
        };
        assert_eq!(project(client.rows().to_vec()), project(rows));
        client.request(ClientRequest::TakeControl).unwrap();
        send(&mut client, "rollback");
        await_text(&mut client, &format!("reply:{pid}:rollback"));
        client.request(ClientRequest::Shutdown).unwrap();
        target.wait();
        println!(
            "N+1 -> N format 2, native {}, original PID {pid}, exact cursor and history, fresh input, planned={planned}",
            std::env::consts::OS
        );
    }
}
pub(super) struct RecoveryState(FixtureState);

pub(super) fn fixture_state() -> RecoveryState {
    RecoveryState(super::fixture_state())
}

impl RecoveryState {
    pub(super) fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for RecoveryState {
    fn drop(&mut self) {
        // A failed assertion must not leave the detached test programs alive.
        let Ok(bytes) = std::fs::read(self.path().join("terminal-catalog-v1.json")) else {
            return;
        };
        let Ok(catalog) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return;
        };
        let target = std::fs::read(self.path().join(TRANSFER_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<lyrel_wire::holder::Decision>(&bytes).ok())
            .map(|decision| decision.target);
        let owner = serde_json::from_value(catalog["owner"].clone()).ok();
        let Some(entries) = catalog["entries"].as_array() else {
            return;
        };
        for entry in entries {
            let Ok(endpoint) = serde_json::from_value::<Endpoint>(entry["endpoint"].clone()) else {
                continue;
            };
            let Ok(mut wire) = endpoint.connect(VERSION, PRIVATE) else {
                continue;
            };
            for owner in [target, owner].into_iter().flatten() {
                if wire.send(&Request::Owner { owner }).is_err() {
                    break;
                }
                if let Ok(Response::Claimed { writer, .. }) = wire.recv() {
                    let _ = wire.send(&Request::Close { writer });
                    let _ = wire.recv::<Response>();
                    break;
                }
            }
        }
    }
}

fn start(state: &Path, retained: usize) -> Runtime {
    start_with_dialect(state, retained, None)
}

fn start_with_dialect(state: &Path, retained: usize, logical: Option<&str>) -> Runtime {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.with_file_name("runtime.log"))
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"));
    command
        .arg(state)
        .env("LYREL_RUNTIME_EVENT_BYTES", retained.to_string())
        .env("LYREL_RECOVERY_FIXTURE_DIR", state.parent().unwrap())
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    if let Some(logical) = logical {
        command.env("LYREL_RUNTIME_LOGICAL_HANDOVER", logical);
    }
    Runtime(command.spawn().unwrap())
}

fn catalog(state: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(state.join("terminal-catalog-v1.json")).unwrap()).unwrap()
}

fn holder(state: &Path, terminal: Terminal) -> (Wire, Writer) {
    let catalog = catalog(state);
    let entry = catalog["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            serde_json::from_value::<Terminal>(entry["terminal"].clone()).unwrap() == terminal
        })
        .unwrap();
    let endpoint: Endpoint = serde_json::from_value(entry["endpoint"].clone()).unwrap();
    let mut wire = endpoint.connect(VERSION, PRIVATE).unwrap();
    let owner = serde_json::from_value(catalog["owner"].clone()).unwrap();
    let Response::Claimed { writer, .. } = rpc(&mut wire, Request::Owner { owner }) else {
        panic!("expected authenticated Holder owner");
    };
    (wire, writer)
}

fn rpc(wire: &mut Wire, request: Request) -> Response {
    wire.send(&request).unwrap();
    wire.recv().unwrap()
}

fn stop(runtime: &mut Runtime) {
    runtime.0.kill().unwrap();
    assert!(!runtime.0.wait().unwrap().success());
}

fn assert_inexact(client: &Client, reason: RecoveryReason) {
    let screen = client.screen().unwrap();
    assert!(
        matches!(&screen.precision, Precision::Inexact { reason: text, .. } if text == reason.message()),
        "{:?}",
        screen.precision
    );
    assert!(screen.retained_output.is_some());
    assert!(!screen.holder_memory_lost);
}
fn foreground(client: &mut Client) -> (Terminal, u32) {
    let terminal = open(client, command());
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground unavailable");
    };
    await_text(client, &format!("original:{pid}"));
    client.request(ClientRequest::TakeControl).unwrap();
    (terminal, pid)
}

#[test]
fn holder_lost_after_commit_does_not_prevent_other_claims() {
    let state = fixture_state();
    let mut source = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let (lost, lost_pid) = foreground(&mut client);
    let (survivor, survivor_pid) = foreground(&mut client);
    let dead_holder = holder_pid(state.path(), lost);
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    kill_holder(dead_holder);

    let mut target = Runtime::start(state.path());
    let mut observer = await_client(state.path());
    observer.attach(lost, SIZE).unwrap();
    let mut returning = await_client(state.path());
    returning.attach(lost, SIZE).unwrap();
    for window in [&observer, &returning] {
        let screen = window.screen().unwrap();
        assert_eq!(screen.process, Process::HolderLost { last_pid: lost_pid });
        assert!(screen.holder_memory_lost);
    }
    returning.attach(survivor, SIZE).unwrap();
    assert_eq!(
        returning.screen().unwrap().process,
        Process::Running { pid: survivor_pid }
    );
    returning.request(ClientRequest::TakeControl).unwrap();
    send(&mut returning, "other-claim-survives");
    await_text(
        &mut returning,
        &format!("reply:{survivor_pid}:other-claim-survives"),
    );
    returning.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

#[test]
fn crash_restores_complete_evidence_and_resumes_original_job() {
    let state = fixture_state();
    let mut source = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let (terminal, pid) = foreground(&mut client);
    send(&mut client, "before-crash");
    await_text(&mut client, &format!("reply:{pid}:before-crash"));
    client.update().unwrap();
    let before = client.screen().unwrap().clone();
    let rows = client.rows().to_vec();
    source.0.kill().unwrap();
    source.0.wait().unwrap();

    let mut target = Runtime::start(state.path());
    let mut returning = await_client(state.path());
    returning.attach(terminal, SIZE).unwrap();
    let screen = returning.screen().unwrap();
    assert_eq!(screen.process, Process::Running { pid });
    assert_eq!(screen.precision, Precision::Exact);
    assert_eq!(screen.history, before.history);
    assert_eq!(screen.cursor, before.cursor);
    assert_eq!(screen.modes, before.modes);
    assert_eq!(returning.rows(), rows);
    assert!(matches!(screen.retained_output, Some(HistoryRange { first: 0, end }) if end > 0));
    returning.request(ClientRequest::TakeControl).unwrap();
    send(&mut returning, "after-crash");
    await_text(&mut returning, &format!("reply:{pid}:after-crash"));
    returning.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

fn print_more() -> Vec<String> {
    #[cfg(unix)]
    return ["/bin/sh", "-c", r#"stty -echo; while IFS= read -r line; do case "$line" in small) for i in 1 2 3 4 5 6; do yes '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ' | head -c 3000; sleep .15; done ;; *) printf 'reply:%s:%s\n' "$$" "$line" ;; esac; printf '\ndone:%s\n' "$line"; done"#].map(str::to_owned).to_vec();
    #[cfg(windows)]
    return ["pwsh.exe", "-NoLogo", "-NoProfile", "-Command", r#"while ($null -ne ($line = [Console]::ReadLine())) { if ($line -eq 'small') { $block = ('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ' + "`r`n") * 100; for ($i=0; $i -lt 6; $i++) { [Console]::Write($block); Start-Sleep -Milliseconds 40 } } else { [Console]::WriteLine(('reply:{0}:{1}' -f $PID, $line)) }; [Console]::WriteLine("done:$line") }"#].map(str::to_owned).to_vec();
}

#[test]
fn disabled_disk_history_transfers_memory_and_recovers_it_after_a_crash() {
    let state = fixture_state();
    let mut source = start(state.path(), 8192);
    let mut client = await_client(state.path());
    let terminal = open(&mut client, print_more());
    client.attach(terminal, SIZE).unwrap();
    client.request(ClientRequest::TakeControl).unwrap();
    send(&mut client, "small");
    await_text(&mut client, "done:small");
    let marker = format!("lyrel-private-{}", uuid::Uuid::new_v4());
    send(&mut client, &marker);
    await_text(&mut client, &format!("done:{marker}"));
    let screen = client.screen().unwrap().clone();
    assert!(screen.retained_output.unwrap().first > 0);
    assert_eq!(screen.precision, Precision::Exact);
    let rows = client.rows().to_vec();
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    assert!(state.path().join(TRANSFER_FILE).is_file());
    assert_private(state.path().parent().unwrap(), &marker);

    let mut target = start(state.path(), 8192);
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert_eq!(client.rows(), rows);
    assert_eq!(client.screen().unwrap().history, screen.history);
    assert_eq!(client.screen().unwrap().process, screen.process);
    assert_eq!(client.screen().unwrap().precision, Precision::Exact);
    stop(&mut target);

    let mut returning = start(state.path(), 8192);
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert_eq!(client.screen().unwrap().precision, Precision::Exact);
    assert_eq!(client.screen().unwrap().process, screen.process);
    assert_eq!(client.rows(), rows);
    client.request(ClientRequest::TakeControl).unwrap();
    send(&mut client, "after-memory");
    await_text(&mut client, "done:after-memory");
    client.request(ClientRequest::Shutdown).unwrap();
    returning.wait();
    assert_private(state.path().parent().unwrap(), &marker);
}

fn assert_private(path: &Path, marker: &str) {
    let numeric_json = serde_json::to_string(marker.as_bytes()).unwrap();
    let numeric_json = &numeric_json.as_bytes()[1..numeric_json.len() - 1];
    for entry in path.read_dir().unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            assert_private(&entry.path(), marker);
            continue;
        }
        let bytes = std::fs::read(entry.path()).unwrap();
        for needle in [marker.as_bytes(), numeric_json] {
            assert!(
                !bytes.windows(needle.len()).any(|window| window == needle),
                "terminal content escaped into {}",
                entry.path().display()
            );
        }
        assert!(!entry.file_name().to_string_lossy().contains("checkpoint"));
    }
}

#[test]
#[ignore = "started as a foreground process by the crash tail integration test"]
fn flood_fixture() {
    use std::io::Write as _;

    let mut out = std::io::stdout().lock();
    writeln!(out, "flood-ready").unwrap();
    out.flush().unwrap();
    let block = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n".repeat(128);
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        if line == "flood" {
            for _ in 0..240 {
                out.write_all(&block).unwrap();
            }
        }
        writeln!(out, "done:{line}").unwrap();
        out.flush().unwrap();
    }
}

#[test]
fn crash_beyond_one_mib_reports_tail_and_keeps_process_interactive() {
    let state = fixture_state();
    let mut source = start(state.path(), 1024 * 1024);
    let mut client = await_client(state.path());
    let terminal = open(
        &mut client,
        vec![
            std::env::current_exe().unwrap().display().to_string(),
            "--exact".into(),
            "local_terminal::recovery::flood_fixture".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ],
    );
    client.attach(terminal, SIZE).unwrap();
    await_text(&mut client, "flood-ready");
    let process = client.screen().unwrap().process.clone();
    let (mut link, writer) = holder(state.path(), terminal);
    stop(&mut source);
    assert!(matches!(
        rpc(
            &mut link,
            Request::Input {
                writer,
                bytes: b"flood\r".to_vec()
            }
        ),
        Response::Written(WriteOutcome::Applied)
    ));
    // The Holder keeps draining while the Runtime is dead. Wait for the
    // foreground completion marker in its retained journal before restarting.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut from = Position::INITIAL;
    let mut suffix = Vec::new();
    loop {
        let Response::Read { evidence, events } = rpc(&mut link, Request::Read { from }) else {
            panic!("missing Holder output evidence");
        };
        if !from.covers(evidence.first_kept) {
            from = evidence.first_kept;
            suffix.clear();
        }
        for event in events {
            assert!(
                event.advance(&mut from),
                "Holder delivered discontinuous retained output"
            );
            if let Event::Output { bytes, .. } = event {
                suffix.extend(bytes);
            }
        }
        if suffix
            .windows(b"done:flood".len())
            .any(|bytes| bytes == b"done:flood")
        {
            assert!(evidence.first_kept.next_needed > 0);
            assert!(evidence.head.next_needed > 1024 * 1024);
            break;
        }
        suffix.drain(..suffix.len().saturating_sub(b"done:flood".len() - 1));
        assert!(
            Instant::now() < deadline,
            "foreground flood did not finish in the Holder: process {:?}, head {:?}, retained from {:?}",
            evidence.process,
            evidence.head,
            evidence.first_kept,
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut target = start(state.path(), 1024 * 1024);
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert_eq!(client.screen().unwrap().process, process);
    assert_inexact(&client, RecoveryReason::MissingOutput);
    await_text(&mut client, "done:flood");
    let retained = client.screen().unwrap().retained_output.unwrap();
    assert!(retained.first > 0 && retained.end > 1024 * 1024);
    assert_eq!(
        client.screen().unwrap().precision,
        Precision::Inexact {
            missing: Some(0..retained.first),
            reason: RecoveryReason::MissingOutput.message().into(),
        }
    );
    client.request(ClientRequest::TakeControl).unwrap();
    send(&mut client, "fresh-after-tail");
    await_text(&mut client, "done:fresh-after-tail");
    client.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

#[cfg(unix)]
#[test]
fn crash_with_missing_resize_reports_geometry_without_a_byte_gap() {
    let state = fixture_state();
    let mut source = start(state.path(), 8192);
    let mut client = await_client(state.path());
    let terminal = open(
        &mut client,
        [
            "/bin/sh",
            "-c",
            "while IFS= read -r line; do printf 'fresh:%s\\n' \"$line\"; done",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    let (mut link, writer) = holder(state.path(), terminal);
    stop(&mut source);
    for index in 0..132 {
        assert!(matches!(
            rpc(
                &mut link,
                Request::Resize {
                    writer,
                    size: Size {
                        rows: 24,
                        cols: 78 + index % 2
                    }
                }
            ),
            Response::Done
        ));
    }
    let Response::Read { evidence, .. } = rpc(
        &mut link,
        Request::Read {
            from: Position::INITIAL,
        },
    ) else {
        panic!("missing retained evidence")
    };
    assert_eq!(evidence.first_kept.next_needed, 0);
    assert!(evidence.first_kept.last_resize > 0);
    let mut target = start(state.path(), 8192);
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert_inexact(&client, RecoveryReason::MissingResize);
    assert!(matches!(
        client.screen().unwrap().precision,
        Precision::Inexact { missing: None, .. }
    ));
    assert_eq!(client.screen().unwrap().size, evidence.current_size);
    client.request(ClientRequest::TakeControl).unwrap();
    send(&mut client, "geometry-resumed");
    await_text(&mut client, "fresh:geometry-resumed");
    client.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

#[cfg(unix)]
#[test]
fn crash_after_unavailable_resources_replays_without_replying() {
    for (esc, reason) in [
        ("_Ga=T,i=77;AA==", RecoveryReason::MissingGraphic),
        ("_t;surface", RecoveryReason::MissingSurface),
        ("_25;blob", RecoveryReason::MissingBlob),
    ] {
        let state = fixture_state();
        let mut source = start(state.path(), 1024 * 1024);
        let mut client = await_client(state.path());
        // The program reads every byte after the restart. A replay-generated DSR
        // reply would corrupt the first fresh input and produce the wrong marker.
        let terminal = open(
            &mut client,
            vec![
                std::env::current_exe().unwrap().display().to_string(),
                "--exact".into(),
                "local_terminal::recovery::resource_fixture".into(),
                "--ignored".into(),
                "--nocapture".into(),
            ],
        );
        client.attach(terminal, SIZE).unwrap();
        await_text(&mut client, "ready");
        let (mut link, writer) = holder(state.path(), terminal);
        stop(&mut source);
        assert!(matches!(
            rpc(
                &mut link,
                Request::Input {
                    writer,
                    bytes: format!("{esc}\n").into_bytes()
                }
            ),
            Response::Written(WriteOutcome::Applied)
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let Response::Read { events, .. } = rpc(
                &mut link,
                Request::Read {
                    from: Position::INITIAL,
                },
            ) else {
                panic!("missing terminal events")
            };
            let bytes = events
                .into_iter()
                .filter_map(|event| match event {
                    lyrel_wire::holder::Event::Output { bytes, .. } => Some(bytes),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>();
            if bytes.windows(9).any(|bytes| bytes == b"recovered") {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut target = start(state.path(), 1024 * 1024);
        let mut client = await_client(state.path());
        client.attach(terminal, SIZE).unwrap();
        assert_inexact(&client, reason);
        await_text(&mut client, "recovered");
        client.request(ClientRequest::TakeControl).unwrap();
        raw_input(&mut client, b"input\n");
        await_text(&mut client, "fresh-resource");
        client.request(ClientRequest::Shutdown).unwrap();
        target.wait();
    }
}

#[cfg(unix)]
#[test]
#[ignore = "started as a foreground process by the recovery integration test"]
fn resource_fixture() {
    use std::io::{BufRead, Write};
    assert!(
        Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success()
    );
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    write!(output, "\r\nready\r\n").unwrap();
    output.flush().unwrap();
    let mut command = String::new();
    input.read_line(&mut command).unwrap();
    write!(output, "\x1b{}\x1b\\\x1b]52;c;c2VjcmV0\x07\x1b]7501;agent\x07\x1b]7577;plugin\x07\x1b[6n\r\nrecovered\r\n", command.trim_end()).unwrap();
    output.flush().unwrap();
    command.clear();
    input.read_line(&mut command).unwrap();
    assert_eq!(command, "input\n");
    write!(output, "\r\nfresh-resource\r\n").unwrap();
    output.flush().unwrap();
    input.read_line(&mut command).unwrap();
}

#[test]
#[ignore = "started as a foreground process by the group integration test"]
fn stream_fixture() {
    use std::io::Write as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering};

    let mode = Arc::new(AtomicU8::new(0));
    let background = mode.clone();
    let writer = std::thread::spawn(move || {
        #[cfg(unix)]
        let (slow, fast) = (
            b"\x1b[Habcdefghijklmnop\r\n".repeat(4),
            b"\x1b[Habcdefghijklmnop\r\n".repeat(256),
        );
        #[cfg(windows)]
        let (slow, fast) = (vec![b's'; 128], vec![b'f'; 3500]);
        let pid = std::process::id();
        let root =
            std::path::PathBuf::from(std::env::var_os("LYREL_RECOVERY_FIXTURE_DIR").unwrap());
        let mut previous = 0;
        loop {
            let current = background.load(Ordering::Acquire);
            if current == 3 {
                break;
            }
            if current != 0 {
                let mut out = std::io::stdout().lock();
                out.write_all(if current == 1 { &slow } else { &fast })
                    .unwrap();
                #[cfg(windows)]
                writeln!(out, "\r").unwrap();
                out.flush().unwrap();
                drop(out);
                if current != previous {
                    let name = if current == 1 { "slow" } else { "fast" };
                    std::fs::write(root.join(format!("started-{pid}-{name}")), []).unwrap();
                }
            }
            previous = current;
            std::thread::sleep(Duration::from_millis(8));
        }
    });
    let pid = std::process::id();
    println!("original:{pid}");
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        match line.as_str() {
            "slow" => mode.store(1, Ordering::Release),
            "fast" => mode.store(2, Ordering::Release),
            "stop" => mode.store(0, Ordering::Release),
            _ => {}
        }
        println!("reply:{pid}:{line}");
    }
    mode.store(3, Ordering::Release);
    writer.join().unwrap();
}

fn streaming(client: &mut Client) -> (Terminal, u32) {
    let fixture = vec![
        std::env::current_exe().unwrap().display().to_string(),
        "--exact".into(),
        "local_terminal::recovery::stream_fixture".into(),
        "--ignored".into(),
        "--nocapture".into(),
    ];
    let terminal = open(client, fixture);
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground unavailable")
    };
    await_text(client, &format!("original:{pid}"));
    client.request(ClientRequest::TakeControl).unwrap();
    (terminal, pid)
}

fn stream_started(state: &Path, pid: u32, mode: &str) {
    let marker = state.with_file_name(format!("started-{pid}-{mode}"));
    let deadline = Instant::now() + Duration::from_secs(3);
    while !marker.is_file() {
        assert!(
            Instant::now() < deadline,
            "fixture did not start {mode} output"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn pin_held(wire: &mut Wire) -> bool {
    let Response::Read { evidence, .. } = rpc(
        wire,
        Request::Read {
            from: Position {
                next_needed: u64::MAX,
                last_resize: u64::MAX,
            },
        },
    ) else {
        panic!("expected authenticated Holder evidence")
    };
    evidence.pinned
}

fn await_pin(wire: &mut Wire) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !pin_held(wire) {
        assert!(
            Instant::now() < deadline,
            "Holder did not pin the terminal during preparation"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn prepare(mut coordinator: Client) -> std::thread::JoinHandle<ClientResponse> {
    std::thread::spawn(move || coordinator.request(ClientRequest::Handover).unwrap())
}

#[test]
fn incomplete_group_releases_pins_and_preserves_both_writer_epochs() {
    for (mode, capacity, reason) in [
        ("fast", 8192, RecoveryReason::PinnedQuota),
        ("slow", 32768, RecoveryReason::TimedOut),
    ] {
        let state = fixture_state();
        // The slow producer deliberately exercises the v1 quiet-window requirement.
        let mut source = start_with_dialect(state.path(), capacity, Some("0"));
        let mut first = await_client(state.path());
        let mut second = await_client(state.path());
        let (quiet, quiet_pid) = foreground(&mut first);
        let (busy, busy_pid) = streaming(&mut second);
        let (mut quiet_holder, quiet_epoch) = holder(state.path(), quiet);
        let (mut busy_holder, busy_epoch) = holder(state.path(), busy);
        let handle = prepare(await_client(state.path()));
        await_pin(&mut busy_holder);
        send(&mut second, mode);
        stream_started(state.path(), busy_pid, mode);

        send(&mut first, "during-preparation");
        await_text(&mut first, &format!("reply:{quiet_pid}:during-preparation"));
        let ClientResponse::HandoverBlocked { blockers } = handle.join().unwrap() else {
            panic!("group should not have committed")
        };
        assert_eq!(blockers.len(), 1, "{blockers:?}");
        assert_eq!(blockers[0].terminal, busy);
        assert_eq!(blockers[0].reason, reason);
        assert!(blockers[0].can_continue && blockers[0].retained.is_some());
        assert!(!state.path().join(TRANSFER_FILE).exists());
        assert!(!pin_held(&mut quiet_holder));
        assert!(!pin_held(&mut busy_holder));
        send(&mut second, "stop");
        await_text(&mut second, &format!("reply:{busy_pid}:stop"));
        assert_eq!(holder(state.path(), quiet).1, quiet_epoch);
        assert_eq!(holder(state.path(), busy).1, busy_epoch);
        for (client, pid) in [(&mut first, quiet_pid), (&mut second, busy_pid)] {
            send(client, "after-abort");
            await_text(client, &format!("reply:{pid}:after-abort"));
        }
        first.request(ClientRequest::Shutdown).unwrap();
        source.wait();
    }
}

#[cfg(unix)]
struct Paused(u32);

#[cfg(unix)]
impl Paused {
    fn new(pid: u32) -> Self {
        // SAFETY: this PID was read through the authenticated fixture Holder.
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGSTOP) }, 0);
        Self(pid)
    }
}

#[cfg(unix)]
impl Drop for Paused {
    fn drop(&mut self) {
        // SAFETY: this resumes the exact Holder paused by the fixture.
        assert_eq!(unsafe { libc::kill(self.0 as i32, libc::SIGCONT) }, 0);
    }
}

#[cfg(unix)]
#[test]
fn interrupted_group_finishes_the_recorded_decision_with_the_same_epochs() {
    use lyrel_wire::holder::Decision;
    for (partial, reduced) in [(false, false), (true, false), (true, true)] {
        let state = fixture_state();
        // A continuously changing but exact v2 terminal can prepare without an exception.
        let mut source = start_with_dialect(state.path(), 32768, reduced.then_some("0"));
        let mut first = await_client(state.path());
        let mut second = await_client(state.path());
        let (one, pid_one) = foreground(&mut first);
        let (two, pid_two) = if reduced {
            streaming(&mut second)
        } else {
            foreground(&mut second)
        };
        let (mut h1, old1) = holder(state.path(), one);
        let (mut h2, old2) = holder(state.path(), two);
        let (request, disclosed) = if reduced {
            let preparation = prepare(await_client(state.path()));
            await_pin(&mut h2);
            send(&mut second, "slow");
            stream_started(state.path(), pid_two, "slow");
            let ClientResponse::HandoverBlocked { blockers } = preparation.join().unwrap() else {
                panic!("expected a named exception")
            };
            assert_eq!(blockers.len(), 1);
            assert_eq!(blockers[0].terminal, two);
            assert_eq!(blockers[0].reason, RecoveryReason::TimedOut);
            send(&mut second, "stop");
            await_text(&mut second, &format!("reply:{pid_two}:stop"));
            (
                ClientRequest::HandoverWithExceptions {
                    accept: blockers.clone(),
                },
                blockers,
            )
        } else {
            (ClientRequest::Handover, Vec::new())
        };
        let ClientResponse::Transferred { target } = first.request(request).unwrap() else {
            panic!("handover not committed")
        };
        source.wait();
        let decision: Decision =
            serde_json::from_slice(&std::fs::read(state.path().join(TRANSFER_FILE)).unwrap())
                .unwrap();
        assert_eq!(decision.target, target);
        assert_eq!(decision.terminals.len(), 2);
        assert_eq!(decision.exceptions, disclosed);
        assert!(
            matches!(rpc(&mut h1, Request::Owner { owner: old1.owner }), Response::Claimed { writer, .. } if writer == old1)
        );
        assert!(
            matches!(rpc(&mut h2, Request::Owner { owner: old2.owner }), Response::Claimed { writer, .. } if writer == old2)
        );
        let first_pid = holder_pid(state.path(), one);
        let second_pid = holder_pid(state.path(), two);
        let _delay = Paused::new(if partial { second_pid } else { first_pid });
        let mut interrupted = start(state.path(), 32768);
        if partial {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if matches!(rpc(&mut h1, Request::Owner { owner: target }), Response::Claimed { writer, .. } if writer.epoch == old1.epoch + 1)
                {
                    break;
                }
                assert!(Instant::now() < deadline, "first Holder was not claimed");
                std::thread::sleep(Duration::from_millis(10));
            }
        } else {
            assert!(
                matches!(rpc(&mut h2, Request::Owner { owner: old2.owner }), Response::Claimed { writer, .. } if writer == old2)
            );
        }
        stop(&mut interrupted);
        drop(_delay);
        let mut resumed = start(state.path(), 32768);
        let mut first = await_client(state.path());
        let mut second = await_client(state.path());
        for (client, terminal, pid, old, link) in [
            (&mut first, one, pid_one, old1, &mut h1),
            (&mut second, two, pid_two, old2, &mut h2),
        ] {
            client.attach(terminal, SIZE).unwrap();
            assert_eq!(client.screen().unwrap().process, Process::Running { pid });
            if reduced && terminal == two {
                assert_inexact(client, RecoveryReason::TimedOut);
            } else {
                assert_eq!(client.screen().unwrap().precision, Precision::Exact);
            }
            assert!(
                matches!(rpc(link, Request::Owner { owner: target }), Response::Claimed { writer, .. } if writer.epoch == old.epoch + 1)
            );
            assert!(
                matches!(rpc(link, Request::Input { writer: old, bytes: b"stale\r".to_vec() }), Response::Error { code, .. } if code == "StaleWriter")
            );
            client.request(ClientRequest::TakeControl).unwrap();
            send(client, "after-recovered-decision");
            await_text(client, &format!("reply:{pid}:after-recovered-decision"));
        }
        assert!(!state.path().join(TRANSFER_FILE).exists());
        first.request(ClientRequest::Shutdown).unwrap();
        resumed.wait();
    }
}

#[cfg(unix)]
const GLYPH: &[u8] = &[
    0, 1, 0, 0, 0, 0, 1, 244, 1, 244, 0, 3, 0, 0, 1, 1, 1, 1, 0, 0, 1, 244, 0, 0, 254, 12, 0, 0, 0,
    0, 1, 244, 0, 0,
];

#[cfg(unix)]
#[test]
#[ignore = "started by the resource handover integration test"]
fn complete_resource_fixture() {
    use base64::Engine as _;
    use std::io::BufRead as _;
    use std::io::Write as _;
    assert!(
        Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success()
    );
    let pid = std::process::id();
    let glyph = base64::engine::general_purpose::STANDARD.encode(GLYPH);
    let marker = format!("resource-{}", uuid::Uuid::new_v4());
    let mut out = std::io::stdout().lock();
    write!(out, "\x1b[3;4H\x1b_Ga=T,f=32,s=1,v=1,i=77,p=12,r=1,c=2,q=2,C=1;of8A/w==\x1b\\\x1b_25a1;r;cp=100000;fmt=glyf;upm=1000;width=2;reply=0;{glyph}\x1b\\\x1b[6;4H\u{100000}\x1b[8;1H{marker}").unwrap();
    out.flush().unwrap();
    let pad = b"\x1b[1;1H".repeat(400);
    for _ in 0..6 {
        out.write_all(&pad).unwrap();
        out.flush().unwrap();
        std::thread::sleep(Duration::from_millis(40));
    }
    write!(out, "\x1b[9;1Hresources-ready:{pid}").unwrap();
    out.flush().unwrap();
    let mut input = std::io::stdin().lock();
    let mut line = String::new();
    while input.read_line(&mut line).unwrap() > 0 {
        write!(out, "\x1b[10;1Hreply:{pid}:{}", line.trim_end()).unwrap();
        out.flush().unwrap();
        line.clear();
    }
}

#[cfg(unix)]
#[test]
fn private_checkpoint_recovers_decoded_graphic_placement_and_glyph_blob() {
    qualify_resource_checkpoint(false);
    qualify_resource_checkpoint(true);
}

#[cfg(unix)]
fn qualify_resource_checkpoint(logical: bool) {
    use lyrel_wire::terminal::{ResourceContent, ResourceId};
    let state = fixture_state();
    let mut source = if logical {
        holder_recovery::start_logical(state.path(), 8192)
    } else {
        start(state.path(), 8192)
    };
    let mut client = await_client(state.path());
    let terminal = open(
        &mut client,
        vec![
            std::env::current_exe().unwrap().display().to_string(),
            "--exact".into(),
            "local_terminal::recovery::complete_resource_fixture".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ],
    );
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground unavailable")
    };
    await_text(&mut client, &format!("resources-ready:{pid}"));
    let screen = client.screen().unwrap().clone();
    assert_eq!(screen.precision, Precision::Exact);
    assert!(screen.retained_output.unwrap().first > 4096);
    let text = client.text();
    let marker = text
        .split_whitespace()
        .find(|part| part.starts_with("resource-"))
        .unwrap();
    assert!(text.contains('\u{100000}'));
    let resources = client.resources().clone();
    assert_eq!(resources.glyphs, [0x100000]);
    assert_eq!(resources.placements.len(), 1);
    let place = &resources.placements[0];
    assert_eq!(place.graphic, ResourceId::Kitty(77));
    assert_eq!(
        (place.id, place.row, place.column, place.rows, place.columns),
        (12, 2, 3, 1, 2)
    );
    let pixels = client.resource(place.graphic).unwrap();
    assert_eq!(
        pixels,
        ResourceContent::Pixels {
            width: 1,
            height: 1,
            channels: 4,
            bytes: vec![161, 255, 0, 255]
        }
    );
    let glyph = client.resource(ResourceId::Glyph(0x100000)).unwrap();
    assert!(
        matches!(&glyph, ResourceContent::Glyph { units_per_em: 1000, width: 2, outlines, colors: None, .. } if outlines == &[GLYPH])
    );
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    assert_private(state.path().parent().unwrap(), marker);
    let mut target = start(state.path(), 8192);
    let mut returning = await_client(state.path());
    returning.attach(terminal, SIZE).unwrap();
    assert_eq!(returning.screen().unwrap().precision, Precision::Exact);
    assert_eq!(
        returning.screen().unwrap().process,
        Process::Running { pid }
    );
    assert_eq!(returning.resources().placements, resources.placements);
    assert_eq!(returning.resources().glyphs, resources.glyphs);
    assert_eq!(returning.resource(place.graphic).unwrap(), pixels);
    assert_eq!(
        returning.resource(ResourceId::Glyph(0x100000)).unwrap(),
        glyph
    );
    returning.request(ClientRequest::TakeControl).unwrap();
    raw_input(&mut returning, b"resources-resumed\n");
    await_text(&mut returning, &format!("reply:{pid}:resources-resumed"));
    let resource_revision = returning.resources().revision;
    assert!(resource_revision.is_some());
    raw_input(&mut returning, b"plain-text\n");
    await_text(&mut returning, &format!("reply:{pid}:plain-text"));
    assert_eq!(returning.resources().revision, resource_revision);
    returning.request(ClientRequest::Shutdown).unwrap();
    target.wait();
    assert_private(state.path().parent().unwrap(), marker);
}

#[test]
fn cancelled_preparation_keeps_original_terminals_writable() {
    let state = fixture_state();
    let mut source = start(state.path(), 32768);
    let mut first = await_client(state.path());
    let mut second = await_client(state.path());
    let (quiet, quiet_pid) = foreground(&mut first);
    let (busy, busy_pid) = streaming(&mut second);
    let epochs = [holder(state.path(), quiet).1, holder(state.path(), busy).1];
    send(&mut second, "slow");
    stream_started(state.path(), busy_pid, "slow");
    let mut coordinator = await_client(state.path());
    let prepare = std::thread::spawn(move || coordinator.request(ClientRequest::Handover));
    let mut newcomer = await_client(state.path());
    let invalid_launch = Launch {
        argv: command(),
        cwd: None,
        size: Size { cols: 0, rows: 0 },
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let error = newcomer
            .request(ClientRequest::Open(invalid_launch.clone()))
            .unwrap_err();
        if error
            .to_string()
            .contains("Runtime is preparing a transfer")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "preparation never refused open: {error:#}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let error = newcomer
        .request(ClientRequest::Open(Launch {
            argv: command(),
            cwd: None,
            size: SIZE,
        }))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Runtime is preparing a transfer"),
        "{error}"
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match first.request(ClientRequest::CancelHandover) {
            Ok(ClientResponse::Done) => break,
            Err(error)
                if error.to_string().contains("NotPreparing") && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            other => panic!("cancellation failed: {other:?}"),
        }
    }
    assert!(
        prepare
            .join()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
    assert!(!state.path().join(TRANSFER_FILE).exists());
    send(&mut second, "stop");
    await_text(&mut second, &format!("reply:{busy_pid}:stop"));
    assert_eq!(holder(state.path(), quiet).1, epochs[0]);
    assert_eq!(holder(state.path(), busy).1, epochs[1]);
    for (client, pid) in [(&mut first, quiet_pid), (&mut second, busy_pid)] {
        send(client, "after-cancel");
        await_text(client, &format!("reply:{pid}:after-cancel"));
    }
    first.request(ClientRequest::Shutdown).unwrap();
    source.wait();
}

#[cfg(unix)]
#[test]
fn exact_crash_catchup_answers_only_the_new_query() {
    let state = fixture_state();
    let mut source = start(state.path(), 32768);
    let mut client = await_client(state.path());
    let terminal = open(
        &mut client,
        vec![
            std::env::current_exe().unwrap().display().to_string(),
            "--exact".into(),
            "local_terminal::byte_fixture".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ],
    );
    client.attach(terminal, SIZE).unwrap();
    let original = client.screen().unwrap().process.clone();
    client.request(ClientRequest::TakeControl).unwrap();
    await_text(&mut client, "started:");
    raw_input(&mut client, b"query\n");
    await_text(&mut client, "answer:1");
    let (mut link, writer) = holder(state.path(), terminal);
    stop(&mut source);
    let Response::Read { evidence, .. } = rpc(
        &mut link,
        Request::Read {
            from: Position::INITIAL,
        },
    ) else {
        panic!("missing Holder evidence")
    };
    assert!(matches!(
        rpc(
            &mut link,
            Request::Input {
                writer,
                bytes: b"query\n".to_vec()
            }
        ),
        Response::Written(WriteOutcome::Applied)
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let Response::Read { events, .. } = rpc(
            &mut link,
            Request::Read {
                from: evidence.head,
            },
        ) else {
            panic!("missing new query")
        };
        if !events.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "foreground did not issue another query"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut target = start(state.path(), 32768);
    let mut returning = await_client(state.path());
    returning.attach(terminal, SIZE).unwrap();
    await_text(&mut returning, "answer:2");
    assert_eq!(returning.screen().unwrap().precision, Precision::Exact);
    assert_eq!(returning.screen().unwrap().process, original);
    assert!(!returning.text().contains("malformed fixture input"));
    returning.request(ClientRequest::TakeControl).unwrap();
    raw_input(&mut returning, b"query\n");
    await_text(&mut returning, "answer:3");
    returning.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}
