use super::*;
use lyrel_wire::holder::{
    COLD_INDEX_VERSION, COLD_PAGE_VERSION, ColdIndex, ColdKey, ColdPage, VERSION,
};

pub(super) fn start_logical(state: &Path, retained: usize) -> Runtime {
    Runtime(
        Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state)
            .env("LYREL_RUNTIME_EVENT_BYTES", retained.to_string())
            .env("LYREL_RUNTIME_LOGICAL_HANDOVER", "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn open_fixture(client: &mut Client, disk: bool) -> (Terminal, u32) {
    let launch = Launch {
        argv: vec![
            std::env::current_exe().unwrap().display().to_string(),
            "--exact".into(),
            "local_terminal::recovery::holder_recovery::foreground_fixture".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ],
        cwd: None,
        size: SIZE,
    };
    let request = if disk {
        ClientRequest::OpenWithDiskHistory(launch)
    } else {
        ClientRequest::Open(launch)
    };
    let ClientResponse::Opened(terminal) = client.request(request).unwrap() else {
        panic!("expected a foreground process")
    };
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground unavailable")
    };
    await_text(client, &format!("live:{pid}"));
    client.request(ClientRequest::TakeControl).unwrap();
    (terminal, pid)
}

#[test]
#[ignore = "started by the native v2 Holder fixture"]
fn foreground_fixture() {
    use std::io::{BufRead, Read, Write};
    assert!(
        Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success()
    );
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let pid = std::process::id();
    write!(output, "\r\nlive:{pid}\r\n").unwrap();
    output.flush().unwrap();
    let mut line = Vec::new();
    let mut queries = 0;
    while input.read_until(b'\n', &mut line).unwrap() != 0 {
        match line.as_slice() {
            b"flood\n" => {
                let batch = b"\x1b[10;1H".repeat(1300);
                for _ in 0..125 {
                    output.write_all(&batch).unwrap();
                    output.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(6));
                }
                output.write_all(b"\r\nflood-done").unwrap();
            }
            b"split\n" => output.write_all(b"\r\nCUT:\xe4").unwrap(),
            b"complete\n" => output.write_all(b"\xb8\xad!\r\n").unwrap(),
            b"graphics\n" => {
                output.write_all(b"\r\ngraphics-start\x1b_").unwrap();
                let payload = [b'x'; 2000];
                for _ in 0..20 {
                    output.write_all(&payload).unwrap();
                    output.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            b"finish\n" => output.write_all(b"\x1b\\\r\ngraphics-finished").unwrap(),
            b"query\n" => {
                output.write_all(b"\x1b[c").unwrap();
                output.flush().unwrap();
                let mut bytes = Vec::new();
                loop {
                    let mut byte = [0];
                    input.read_exact(&mut byte).unwrap();
                    bytes.push(byte[0]);
                    if byte[0] == b'c' {
                        break;
                    }
                    assert!(bytes.len() < 32);
                }
                assert_eq!(bytes, b"\x1b[?62;4;6;22;52c");
                queries += 1;
                write!(output, "\r\nquery:{queries}").unwrap();
            }
            b"fresh\n" => write!(output, "\r\nfresh:{pid}").unwrap(),
            extra => panic!("unexpected or duplicate foreground input {extra:?}"),
        }
        output.flush().unwrap();
        line.clear();
    }
}

fn v2(state: &Path, terminal: Terminal) -> (Wire, Writer) {
    let record = catalog(state);
    let entry = record["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            serde_json::from_value::<Terminal>(entry["terminal"].clone()).unwrap() == terminal
        })
        .unwrap();
    let endpoint: Endpoint = serde_json::from_value(entry["holder_endpoint"].clone()).unwrap();
    assert!(endpoint.connect(1, PRIVATE).is_err());
    let mut link = endpoint.connect(VERSION, PRIVATE).unwrap();
    let owner = serde_json::from_value(record["owner"].clone()).unwrap();
    let Response::Claimed { writer, .. } = rpc(&mut link, Request::Owner { owner }) else {
        panic!("v2 Holder did not authenticate the current writer")
    };
    (link, writer)
}

fn evidence(link: &mut Wire) -> lyrel_wire::holder::Evidence {
    let Response::Read { evidence, .. } = rpc(
        link,
        Request::Read {
            from: Position {
                next_needed: u64::MAX,
                last_resize: u64::MAX,
            },
        },
    ) else {
        panic!("missing Holder evidence")
    };
    evidence
}

#[test]
fn logical_handover_pins_split_utf8_and_orders_successive_resizes() {
    let state = fixture_state();
    let mut source = start_logical(state.path(), 256 * 1024);
    let mut client = await_client(state.path());
    let (terminal, pid) = open_fixture(&mut client, false);
    let (mut link, writer) = v2(state.path(), terminal);
    raw_input(&mut client, b"flood\n");
    await_text(&mut client, "flood-done");
    assert!(evidence(&mut link).head.next_needed > 1024 * 1024);
    raw_input(&mut client, b"query\n");
    await_text(&mut client, "query:1");
    raw_input(&mut client, b"split\n");
    await_text(&mut client, "CUT:");
    let cut = evidence(&mut link).head;
    let size = Size { cols: 69, rows: 14 };
    for next in [Size { cols: 71, rows: 16 }, size] {
        assert!(matches!(
            client.request(ClientRequest::Resize(next)).unwrap(),
            ClientResponse::Done
        ));
    }
    let now = evidence(&mut link).head;
    assert_eq!(now.next_needed, cut.next_needed);
    assert_eq!(now.last_resize, cut.last_resize + 2);
    client.update().unwrap();
    let before = client.screen().unwrap().cursor;
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    let mut target = start(state.path(), 256 * 1024);
    let mut client = await_client(state.path());
    client.attach(terminal, size).unwrap();
    let screen = client.screen().unwrap();
    assert_eq!(
        (screen.process.clone(), screen.cursor, screen.geometry_rev),
        (Process::Running { pid }, before, now.last_resize)
    );
    assert_eq!(screen.precision, Precision::Exact);
    assert!(
        matches!(rpc(&mut link, Request::Input { writer, bytes: b"fresh\n".to_vec() }), Response::Error { code, .. } if code == "StaleWriter")
    );
    let (mut link, writer) = v2(state.path(), terminal);
    let Response::Recovery(recovery) = rpc(&mut link, Request::ReadRecovery { writer }) else {
        panic!("missing v2 material")
    };
    let checkpoint = recovery.checkpoint.unwrap();
    assert_eq!(
        (
            checkpoint.through.next_needed,
            checkpoint.through.last_resize
        ),
        (cut.next_needed - 1, cut.last_resize)
    );
    client.request(ClientRequest::TakeControl).unwrap();
    raw_input(&mut client, b"complete\n");
    await_text(&mut client, "CUT:中!");
    raw_input(&mut client, b"query\n");
    await_text(&mut client, "query:2");
    raw_input(&mut client, b"fresh\n");
    await_text(&mut client, &format!("fresh:{pid}"));
    client.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

#[test]
fn unfinished_graphics_over_budget_aborts_the_whole_group() {
    let state = fixture_state();
    let mut source = start_logical(state.path(), 8192);
    let mut one = await_client(state.path());
    let mut two = await_client(state.path());
    let (mut quiet, _) = open_fixture(&mut one, false);
    let (mut busy, mut pid) = open_fixture(&mut two, false);
    if busy.id < quiet.id {
        std::mem::swap(&mut one, &mut two);
        std::mem::swap(&mut quiet, &mut busy);
        let Process::Running { pid: running } = two.screen().unwrap().process else {
            unreachable!()
        };
        pid = running;
    }
    let (mut q, quiet_writer) = v2(state.path(), quiet);
    let (mut b, busy_writer) = v2(state.path(), busy);
    let initial = evidence(&mut b).head.next_needed;
    raw_input(&mut two, b"graphics\n");
    await_text(&mut two, "graphics-start");
    let deadline = Instant::now() + Duration::from_secs(3);
    while evidence(&mut b).head.next_needed < initial + 40_000 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let ClientResponse::HandoverBlocked { blockers } =
        one.request(ClientRequest::Handover).unwrap()
    else {
        panic!("unrecoverable fragment must block the group")
    };
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].terminal, busy);
    assert_eq!(blockers[0].reason, RecoveryReason::PinnedQuota);
    assert!(blockers[0].can_continue);
    assert!(!pin_held(&mut q) && !pin_held(&mut b));
    assert_eq!(v2(state.path(), quiet).1, quiet_writer);
    assert_eq!(v2(state.path(), busy).1, busy_writer);
    raw_input(&mut two, b"finish\n");
    await_text(&mut two, "graphics-finished");
    raw_input(&mut two, b"fresh\n");
    await_text(&mut two, &format!("fresh:{pid}"));
    assert!(matches!(
        one.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    let mut target = start(state.path(), 8192);
    let mut two = await_client(state.path());
    two.attach(busy, SIZE).unwrap();
    assert_eq!(two.screen().unwrap().process, Process::Running { pid });
    assert_eq!(two.screen().unwrap().precision, Precision::Exact);
    two.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

#[test]
fn compatible_reader_uses_committed_encrypted_history_and_rejects_stale_material() {
    use aes_gcm::{
        Aes256Gcm, Nonce,
        aead::{AeadInOut, KeyInit},
    };
    let state = fixture_state();
    let mut source = start_logical(state.path(), 32768);
    let mut client = await_client(state.path());
    let (terminal, pid) = open_fixture(&mut client, true);
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    let mut target = start(state.path(), 32768);
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    let (mut holder, writer) = v2(state.path(), terminal);
    let Response::Recovery(material) = rpc(&mut holder, Request::ReadRecovery { writer }) else {
        panic!("expected recovery material")
    };
    let checkpoint = material.checkpoint.unwrap();
    let Response::ColdWriter(key_generation) =
        rpc(&mut holder, Request::BeginColdWrite { writer, terminal })
    else {
        panic!("could not reserve a key generation")
    };
    let mut grid = lyrel_vt::Grid::new(SIZE, 2048);
    for _ in 0..232 {
        grid.advance(b"fixture-cold-only-diagnostic\r\n");
    }
    let lyrel_vt::EncodedPage {
        first,
        end,
        rows,
        data: mut ciphertext,
    } = grid.encode_cold_page(0).unwrap();
    let page = ColdPage {
        id: uuid::Uuid::new_v4(),
        version: COLD_PAGE_VERSION,
        first,
        end,
        rows,
        key_generation,
        nonce: [0; 12],
        ciphertext_len: (ciphertext.len() + 16) as u32,
    };
    let key = [73; 32];
    Aes256Gcm::new((&key).into())
        .encrypt_in_place(
            &Nonce::from(page.nonce),
            &page.aad(terminal),
            &mut ciphertext,
        )
        .unwrap();
    std::fs::write(state.path().join(page.file_name()), ciphertext).unwrap();
    let index = ColdIndex {
        version: COLD_INDEX_VERSION,
        terminal,
        generation: 1,
        pages: vec![page],
        evicted: Vec::new(),
        keys: vec![ColdKey {
            key,
            generation: key_generation,
        }],
    };
    let request = |writer, expected| Request::CommitCold {
        writer,
        terminal,
        expected,
        index: index.clone(),
        checkpoint: checkpoint.clone(),
    };
    assert!(matches!(
        rpc(
            &mut holder,
            request(
                Writer {
                    epoch: writer.epoch - 1,
                    ..writer
                },
                0
            )
        ),
        Response::Error { .. }
    ));
    holder.send(&request(writer, 0)).unwrap();
    drop(holder);
    let (mut holder, _) = v2(state.path(), terminal);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let Response::Recovery(material) = rpc(&mut holder, Request::ReadRecovery { writer })
        else {
            panic!("expected recovery material")
        };
        if material.cold.is_some_and(|index| index.generation == 1) {
            break;
        }
        assert!(Instant::now() < deadline);
    }
    assert!(
        matches!(rpc(&mut holder, request(writer, 0)), Response::Error { code, .. } if code == "ColdConflict")
    );
    stop(&mut target);
    let mut reader = start(state.path(), 32768);
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert_eq!(client.screen().unwrap().process, Process::Running { pid });
    assert_eq!(client.screen().unwrap().precision, Precision::Exact);
    let ClientResponse::History { rows, .. } = client
        .request(ClientRequest::History {
            before: 2,
            limit: 2,
        })
        .unwrap()
    else {
        panic!("expected recovered history")
    };
    assert!(lyrel_client::render(&rows, false).contains("fixture-cold-only-diagnostic"));
    let (mut holder, _) = v2(state.path(), terminal);
    assert!(
        matches!(rpc(&mut holder, Request::BeginColdWrite { writer, terminal }), Response::ColdWriter(next) if next > key_generation)
    );
    client.request(ClientRequest::TakeControl).unwrap();
    raw_input(&mut client, b"fresh\n");
    await_text(&mut client, &format!("fresh:{pid}"));
    client.request(ClientRequest::Shutdown).unwrap();
    reader.wait();
}

#[test]
#[ignore = "requires an independently built M1 Holder"]
fn legacy_holder_takes_exact_prefix_then_reports_budget_blocker() {
    let state = fixture_state();
    let baseline = std::path::PathBuf::from(std::env::var_os("LYREL_ROLLBACK_N").unwrap());
    let mut source = Runtime(
        Command::new(baseline.join("lyrel-runtime"))
            .arg(state.path())
            .arg(baseline.join("lyrel-holder"))
            .env("LYREL_RUNTIME_EVENT_BYTES", "262144")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut client = await_client(state.path());
    let (terminal, pid) = open_fixture(&mut client, false);
    assert!(
        catalog(state.path())["entries"][0]
            .get("holder_endpoint")
            .is_none()
    );
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    let mut target = start_logical(state.path(), 262144);
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert_eq!(client.screen().unwrap().precision, Precision::Exact);
    assert_eq!(client.screen().unwrap().process, Process::Running { pid });
    client.request(ClientRequest::TakeControl).unwrap();
    raw_input(&mut client, b"flood\n");
    await_text(&mut client, "flood-done");
    let ClientResponse::HandoverBlocked { blockers } =
        client.request(ClientRequest::Handover).unwrap()
    else {
        panic!("legacy evidence cannot recover an expired prefix")
    };
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].terminal, terminal);
    assert_eq!(blockers[0].reason, RecoveryReason::CheckpointQuota);
    assert!(blockers[0].missing.is_some() && blockers[0].can_continue);
    raw_input(&mut client, b"fresh\n");
    await_text(&mut client, &format!("fresh:{pid}"));
    client.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}
