use super::*;
use lyrel_transport::PUBLIC;
use lyrel_wire::holder::Event;
use lyrel_wire::terminal::{CLIENT_VERSION, Row};

const RETAINED: &str = "8192";
const RESIZED: Size = Size { cols: 48, rows: 18 };

fn artifact(stage: &str) -> std::path::PathBuf {
    std::env::var_os(stage)
        .unwrap_or_else(|| panic!("missing {stage}"))
        .into()
}

fn runtime(package: &Path, state: &Path) -> Runtime {
    Runtime(
        Command::new(package.join("lyrel-runtime"))
            .arg(state)
            .arg(package.join("lyrel-holder"))
            .env("LYREL_NEXT_EVENT_BYTES", RETAINED)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn client_cli(package: &Path, state: &Path, args: &[String]) -> Vec<u8> {
    let output = Command::new(package.join("lyrel-client"))
        .arg(state)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn foreground_args(fixture: &str) -> Vec<String> {
    vec![
        std::env::current_exe().unwrap().display().to_string(),
        "--exact".into(),
        fixture.into(),
        "--ignored".into(),
        "--nocapture".into(),
    ]
}

fn open_job(package: &Path, state: &Path, fixture: &str) -> Terminal {
    let mut args = vec!["open-with-disk-history".into()];
    args.extend(foreground_args(fixture));
    serde_json::from_slice(&client_cli(package, state, &args)).unwrap()
}

fn retained_position(link: &mut Wire) -> lyrel_wire::holder::Evidence {
    let Response::Read { evidence, .. } = rpc(
        link,
        Request::Read {
            from: Position {
                next_needed: u64::MAX,
                last_resize: u64::MAX,
            },
        },
    ) else {
        panic!("missing Holder evidence");
    };
    evidence
}

fn read_checkpoint(
    state: &Path,
    terminal: Terminal,
    head: Position,
) -> (Vec<u8>, serde_json::Value) {
    let file = state.join(format!("terminal-checkpoint-{}-v1.json", terminal.id));
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(bytes) = std::fs::read(&file) {
            let disk: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if serde_json::from_value::<Position>(disk["through"].clone()).unwrap() == head {
                return (bytes, disk);
            }
        }
        assert!(
            Instant::now() < deadline,
            "checkpoint did not cover {head:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn emit_evidence(name: &str, bytes: &[u8]) {
    if let Some(dir) = std::env::var_os("LYREL_ROLLBACK_EVIDENCE") {
        std::fs::write(Path::new(&dir).join(name), bytes).unwrap();
    }
}

fn comparable_history(client: &mut Client) -> Vec<Row> {
    let range = client.screen().unwrap().history;
    let mut before = range.end;
    let mut rows = Vec::new();
    while before > range.first {
        let ClientResponse::History {
            available,
            rows: page,
        } = client
            .request(ClientRequest::History { before, limit: 64 })
            .unwrap()
        else {
            panic!("expected a history page");
        };
        assert_eq!(available, range);
        let next = page.first().unwrap().anchor;
        assert!(next < before);
        before = next;
        rows.extend(page.into_iter().filter(|row| {
            !lyrel_client::render(std::slice::from_ref(row), false).contains("started:")
        }));
    }
    rows
}

fn handover(client: &mut Client, source: &mut Runtime) {
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
}

fn qualify(newer: &Path, older: &Path, format: u64, label: &str, planned: bool) {
    let state = fixture_state();
    let continuous_state = fixture_state();
    let opening_package = if planned { older } else { newer };
    let mut source = runtime(opening_package, state.path());
    let mut continuous = runtime(newer, continuous_state.path());
    let mut actual = await_client(state.path());
    let mut baseline = await_client(continuous_state.path());
    let terminal = open_job(opening_package, state.path(), "byte_fixture");
    if planned {
        actual.attach(terminal, SIZE).unwrap();
        await_text(&mut actual, "started:");
        let process = actual.screen().unwrap().process.clone();
        let (_, writer) = holder(state.path(), terminal);
        handover(&mut actual, &mut source);
        source = runtime(newer, state.path());
        actual = await_client(state.path());
        actual.attach(terminal, SIZE).unwrap();
        let screen = actual.screen().unwrap();
        assert_eq!(screen.process, process);
        assert_eq!(screen.precision, Precision::Exact);
        assert!(!screen.controlling);
        let (_, upgraded) = holder(state.path(), terminal);
        assert_eq!(upgraded.epoch, writer.epoch + 1);
    }
    let reference = open_job(newer, continuous_state.path(), "byte_fixture");
    let mut original_pid = 0;
    let mut baseline_pid = 0;
    for (client, id, pid) in [
        (&mut actual, terminal, &mut original_pid),
        (&mut baseline, reference, &mut baseline_pid),
    ] {
        client.attach(id, SIZE).unwrap();
        let Process::Running { pid: running } = client.screen().unwrap().process else {
            panic!("foreground unavailable");
        };
        *pid = running;
        await_text(client, &format!("started:{running}"));
        client.request(ClientRequest::TakeControl).unwrap();
        // Let the Runtime catch up after each sub-quota burst. The whole
        // transcript outgrows the Holder tail without losing archived bytes.
        for batch in 1..=4 {
            raw_input(client, b"fill\n");
            await_text(client, &format!("fill-complete:{batch}"));
        }
        raw_input(client, b"query\n");
        await_text(client, "answer:1");
        raw_input(client, b"split\n");
        await_text(client, "CUT:");
        raw_input(client, b"csi\n");
        await_text(client, "CUT:中");
        raw_input(client, b"finish\n");
        await_text(client, "STYLEEND");
        client
            .request(ClientRequest::Resize(Size { cols: 39, rows: 15 }))
            .unwrap();
        client.request(ClientRequest::Resize(RESIZED)).unwrap();
        raw_input(client, b"query-start\n");
        await_text(client, "query-pending:");
    }
    assert_ne!(original_pid, baseline_pid);
    let (mut link, writer) = holder(state.path(), terminal);
    let evidence = retained_position(&mut link);
    assert!(evidence.first_kept.next_needed > 0);
    let (bytes, disk) = read_checkpoint(state.path(), terminal, evidence.head);
    assert_eq!(disk["version"], format);
    if format == 2 {
        assert_eq!(
            serde_json::from_value::<Size>(disk["initial_size"].clone()).unwrap(),
            SIZE
        );
    } else {
        assert!(disk.get("initial_size").is_none());
    }
    let events: Vec<Event> = serde_json::from_value(disk["events"].clone()).unwrap();
    let mut resizes = events.iter().filter_map(|event| match event {
        Event::Resize {
            offset,
            serial,
            size,
        } => Some((*offset, *serial, *size)),
        Event::Output { .. } => None,
    });
    let (offset, serial, size) = resizes.next().unwrap();
    assert_eq!((serial, size), (1, Size { cols: 39, rows: 15 }));
    assert_eq!(resizes.next(), Some((offset, 2, RESIZED)));
    assert!(resizes.next().is_none());
    let runtime_endpoint = Endpoint::runtime(state.path()).unwrap();
    assert!(
        runtime_endpoint
            .connect(CLIENT_VERSION + 1, PUBLIC)
            .is_err()
    );
    let entry = &catalog(state.path())["entries"][0];
    let holder_endpoint: Endpoint = serde_json::from_value(entry["endpoint"].clone()).unwrap();
    assert!(
        holder_endpoint
            .connect(HOLDER_VERSION + 1, PRIVATE)
            .is_err()
    );
    if planned {
        handover(&mut actual, &mut source);
    } else {
        assert!(matches!(
            rpc(&mut link, Request::ReadCheckpoint { writer }),
            Response::Checkpoint(None)
        ));
        emit_evidence(&format!("{label}-terminal.json"), &bytes);
        stop(&mut source);
    }
    drop(actual);
    let mut target = runtime(older, state.path());
    let mut actual = await_client(state.path());
    let listed: Terminal =
        serde_json::from_slice(&client_cli(older, state.path(), &["list".into()])).unwrap();
    assert_eq!(listed, terminal);
    actual.attach(terminal, RESIZED).unwrap();
    let screen = actual.screen().unwrap();
    assert_eq!(screen.process, Process::Running { pid: original_pid });
    assert_eq!(screen.precision, Precision::Exact);
    assert_eq!(screen.geometry_rev, 2);
    assert!(!screen.controlling);
    let (_, after_writer) = holder(state.path(), terminal);
    if planned {
        assert_eq!(after_writer.epoch, writer.epoch + 1);
        assert_ne!(after_writer.owner, writer.owner);
    } else {
        assert_eq!(after_writer, writer);
    }
    actual.request(ClientRequest::TakeControl).unwrap();
    for client in [&mut actual, &mut baseline] {
        raw_input(client, b"query-end\n");
        await_text(client, "answer:2");
        raw_input(client, b"query\n");
        await_text(client, "answer:3");
        assert!(!client.text().contains("malformed fixture input"));
    }
    let screen = actual.screen().unwrap().clone();
    let expected = baseline.screen().unwrap();
    assert_eq!(
        (screen.cursor, screen.modes, screen.history),
        (expected.cursor, expected.modes, expected.history)
    );
    assert_eq!(actual.rows(), baseline.rows());
    let history = comparable_history(&mut actual);
    assert!(history.iter().any(|row| row.wrapped));
    assert_eq!(history, comparable_history(&mut baseline));
    raw_input(&mut actual, b"fresh\n");
    await_text(&mut actual, &format!("fresh:{original_pid}"));
    actual.request(ClientRequest::Shutdown).unwrap();
    baseline.request(ClientRequest::Shutdown).unwrap();
    target.wait();
    continuous.wait();
    println!(
        "{label}: native {} PTY, Client–Runtime {}, Runtime–Holder {}, checkpoint {}; original process, exact grid/cursor/modes/wrapping/history, queries 1→2→3, resize serials 1→2 at offset {offset}, {}",
        std::env::consts::OS,
        CLIENT_VERSION,
        HOLDER_VERSION,
        format,
        if planned {
            "planned handover"
        } else {
            "persisted recovery"
        }
    );
}

#[test]
#[ignore = "requires three independently built Next candidate packages"]
fn adjacent_terminal_rollbacks_preserve_the_original_foreground() {
    let n = artifact("LYREL_ROLLBACK_N");
    let n1 = artifact("LYREL_ROLLBACK_N1");
    let n2 = artifact("LYREL_ROLLBACK_N2");
    for planned in [false, true] {
        qualify(&n1, &n, 1, "N+1-to-N", planned);
        qualify(&n2, &n1, 2, "N+2-to-N+1", planned);
    }
}

#[test]
#[ignore = "requires independently built N+1 and N+2 candidate packages"]
fn rollback_reports_missing_graphic_and_keeps_original_process() {
    let n2 = artifact("LYREL_ROLLBACK_N2");
    let n1 = artifact("LYREL_ROLLBACK_N1");
    let state = fixture_state();
    let mut source = runtime(&n2, state.path());
    let mut original = await_client(state.path());
    let terminal = open_job(&n2, state.path(), "recovery::resource_fixture");
    original.attach(terminal, SIZE).unwrap();
    await_text(&mut original, "ready");
    let process = original.screen().unwrap().process.clone();
    assert!(matches!(process, Process::Running { .. }));
    let (mut link, writer) = holder(state.path(), terminal);
    let before = retained_position(&mut link).head;
    read_checkpoint(state.path(), terminal, before);
    stop(&mut source);
    assert!(matches!(
        rpc(
            &mut link,
            Request::Input {
                writer,
                bytes: b"_Ga=T,i=77;AA==\n".to_vec(),
            }
        ),
        Response::Written(WriteOutcome::Applied)
    ));
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let Response::Read { events, .. } = rpc(&mut link, Request::Read { from: before }) else {
            panic!("missing retained output");
        };
        let bytes: Vec<_> = events
            .into_iter()
            .filter_map(|event| match event {
                Event::Output { bytes, .. } => Some(bytes),
                Event::Resize { .. } => None,
            })
            .flatten()
            .collect();
        if bytes.windows(9).any(|window| window == b"recovered") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "resource producer did not write the missing graphic"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut target = runtime(&n1, state.path());
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert_eq!(client.screen().unwrap().process, process);
    assert_inexact(&client, RecoveryReason::MissingGraphic);
    assert!(matches!(
        client.screen().unwrap().precision,
        Precision::Inexact { missing: None, .. }
    ));
    client.request(ClientRequest::TakeControl).unwrap();
    raw_input(&mut client, b"input\n");
    await_text(&mut client, "fresh-resource");
    client.request(ClientRequest::Shutdown).unwrap();
    target.wait();
    println!(
        "N+2-to-N+1: Inexact (missing graphic, no missing byte range), original foreground interactive"
    );
}
