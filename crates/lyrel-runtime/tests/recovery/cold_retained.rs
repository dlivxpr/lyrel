#[test]
#[ignore = "requires retained N+1 and production N+2 packages, including the 60-second idle window"]
fn production_cold_history_and_live_cut_roll_back_to_retained_n_plus_one() {
    use lyrel_wire::holder::{Event, Evidence, Position};
    use lyrel_wire::terminal::{Row, WriteOutcome};

    fn package(variable: &str) -> std::path::PathBuf {
        std::env::var_os(variable)
            .unwrap_or_else(|| panic!("missing {variable}"))
            .into()
    }

    fn candidate(package: &Path, state: &Path) -> Runtime {
        Runtime(
            Command::new(package.join("lyrel-runtime"))
                .arg(state)
                .arg(package.join("lyrel-holder"))
                .env("LYREL_RUNTIME_EVENT_BYTES", "262144")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    fn evidence(wire: &mut lyrel_transport::Wire) -> Evidence {
        wire.send(&Request::Read {
            from: Position {
                next_needed: u64::MAX,
                last_resize: u64::MAX,
            },
        })
        .unwrap();
        let Response::Read { evidence, .. } = wire.recv().unwrap() else {
            panic!("missing Holder evidence")
        };
        evidence
    }

    fn history(client: &mut Client) -> Vec<Row> {
        let range = client.screen().unwrap().history;
        let mut before = range.end;
        let mut pages = Vec::new();
        while before > range.first {
            let ClientResponse::History { available, rows } = client
                .request(ClientRequest::History { before, limit: 64 })
                .unwrap()
            else {
                panic!("missing history")
            };
            assert_eq!(available, range);
            let next = rows.first().unwrap().anchor;
            assert!(next < before);
            before = next;
            pages.push(rows);
        }
        pages
            .into_iter()
            .rev()
            .flatten()
            .map(|mut row| {
                if lyrel_client::render(std::slice::from_ref(&row), false).contains("ready:") {
                    row.runs.clear();
                }
                row
            })
            .collect()
    }

    let n2 = package("LYREL_ROLLBACK_N2");
    let n1 = package("LYREL_ROLLBACK_N1");
    let state = super::super::recovery::fixture_state();
    let reference = super::super::recovery::fixture_state();
    let mut source = candidate(&n2, state.path());
    let mut continuous = candidate(&n2, reference.path());
    let (mut current, terminal, pid) = open_fixture(state.path(), true);
    let (mut uninterrupted, ref_terminal, ref_pid) = open_fixture(reference.path(), true);
    assert_ne!(pid, ref_pid);
    for client in [&mut current, &mut uninterrupted] {
        input(client, "line\n");
        wait_visible(client, |client| client.text().contains("line-done"));
    }
    let start = Instant::now();
    let cold = until(Duration::from_secs(66), || {
        assert!(
            start.elapsed().as_secs() >= 58 || files(state.path()).is_empty(),
            "cold page appeared before idle"
        );
        let original = index(state.path(), terminal).1?;
        index(reference.path(), ref_terminal).1?;
        Some(original)
    });
    let idle = start.elapsed();
    assert!(idle.as_secs() >= 59);
    let selection = current.find_history(terminal, HIT).unwrap().unwrap();
    assert_eq!(selection.first.grapheme, 1190);
    assert_eq!(current.history_selection_text(selection).unwrap(), HIT);
    let first = lyrel_vt::Position::from(selection.first).into();
    assert!(
        cold.pages
            .iter()
            .any(|page| (page.first..page.end).contains(&first))
    );
    let (mut wire, previous) = holder(state.path(), terminal);
    for client in [&mut current, &mut uninterrupted] {
        input(client, "flood\n");
        wait_visible(client, |client| client.text().contains("flood-done"));
        input(client, "query\n");
        wait_visible(client, |client| client.text().contains("reply:1"));
        input(client, "split\n");
        wait_visible(client, |client| client.text().contains("CUT:"));
    }
    let split = evidence(&mut wire).head;
    assert!(split.next_needed > 1024 * 1024);
    let middle = lyrel_wire::terminal::Size { rows: 9, ..WIDE };
    for client in [&mut current, &mut uninterrupted] {
        for size in [middle, WIDE] {
            assert_eq!(
                client.request(ClientRequest::Resize(size)).unwrap(),
                ClientResponse::Done
            );
            wait_visible(client, |client| client.screen().unwrap().size == size);
        }
    }
    let head = evidence(&mut wire).head;
    assert_eq!(head.next_needed, split.next_needed);
    assert_eq!(head.last_resize, split.last_resize + 2);
    let mut coordinator = await_client(state.path());
    let decision = coordinator.request(ClientRequest::Handover).unwrap();
    assert!(
        matches!(decision, ClientResponse::Transferred { .. }),
        "{decision:?}"
    );
    source.wait();
    let mut target = candidate(&n1, state.path());
    let mut actual = await_client(state.path());
    actual.attach(terminal, WIDE).unwrap();
    let screen = actual.screen().unwrap();
    assert_eq!(screen.process, Process::Running { pid });
    assert_eq!(screen.precision, Precision::Exact);
    assert_eq!(screen.geometry_rev, head.last_resize);
    assert!(!screen.controlling);
    let (mut new_link, writer) = holder(state.path(), terminal);
    assert_eq!(writer.epoch, previous.epoch + 1);
    assert_ne!(writer.owner, previous.owner);
    wire.send(&Request::Input {
        writer: previous,
        bytes: b"fresh\n".to_vec(),
    })
    .unwrap();
    assert!(
        matches!(wire.recv::<Response>().unwrap(), Response::Error { code, .. } if code == "StaleWriter")
    );
    new_link.send(&Request::ReadRecovery { writer }).unwrap();
    let Response::Recovery(material) = new_link.recv().unwrap() else {
        panic!("missing recovery material")
    };
    let checkpoint = material.checkpoint.unwrap();
    assert_eq!(checkpoint.version, 3);
    assert_eq!(
        checkpoint.through,
        Position {
            next_needed: split.next_needed - 1,
            last_resize: split.last_resize
        }
    );
    assert_eq!(material.cold.unwrap().pages, cold.pages);
    new_link
        .send(&Request::Read {
            from: checkpoint.through,
        })
        .unwrap();
    let Response::Read { events, .. } = new_link.recv().unwrap() else {
        panic!("missing split events")
    };
    assert!(
        matches!(&events[..], [Event::Output { bytes, .. }, Event::Resize { serial: first, size: size1, .. }, Event::Resize { serial: second, size: size2, .. }] if bytes == &[0xe4] && *first == split.last_resize + 1 && *second == head.last_resize && *size1 == middle && *size2 == WIDE)
    );
    let mut ordinary = await_client(reference.path());
    ordinary.attach(ref_terminal, WIDE).unwrap();
    for client in [&mut actual, &mut ordinary] {
        client.request(ClientRequest::TakeControl).unwrap();
        for (request, wanted) in [
            ("complete", "CUT:中!"),
            ("query", "reply:2"),
            ("query", "reply:3"),
        ] {
            assert_eq!(
                client
                    .request(ClientRequest::Input(format!("{request}\n").into_bytes()))
                    .unwrap(),
                ClientResponse::Written(WriteOutcome::Applied)
            );
            await_text(client, wanted);
        }
    }
    let screen = actual.screen().unwrap();
    let expected = ordinary.screen().unwrap();
    assert_eq!(
        (screen.cursor, screen.modes, screen.geometry_rev),
        (expected.cursor, expected.modes, expected.geometry_rev)
    );
    assert_eq!(actual.rows(), ordinary.rows());
    let rows = history(&mut actual);
    assert_eq!(rows, history(&mut ordinary));
    let raw = rows
        .iter()
        .flat_map(|row| row.runs.iter())
        .flat_map(|run| run.cells.iter().map(String::as_str))
        .collect::<String>();
    assert!(raw.contains(&long_line()));
    let cli = Command::new(n1.join("lyrel-client"))
        .arg(state.path())
        .arg("attach")
        .arg(serde_json::to_string(&terminal).unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut cli = cli;
    cli.stdin
        .as_mut()
        .unwrap()
        .write_all(b"/history\n/history\n/history\n/quit\n")
        .unwrap();
    let output = cli.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("diagnost"));
    actual
        .request(ClientRequest::Input(b"fresh\n".to_vec()))
        .unwrap();
    await_text(&mut actual, &format!("fresh:{pid}"));
    let evidence = serde_json::json!({"pid": pid, "uninterrupted_pid": ref_pid, "idle_ms": idle.as_millis(), "cut": checkpoint.through, "ordered_head": head, "writer_epoch": [previous.epoch, writer.epoch], "selection": {"anchor": selection.first.anchor, "grapheme": selection.first.grapheme, "text": HIT}, "cold_pages": cold.pages, "compared_history_rows": rows.len(), "replies": [1, 2, 3]});
    if let Some(dir) = std::env::var_os("LYREL_ROLLBACK_EVIDENCE") {
        std::fs::write(
            Path::new(&dir).join("N+2-to-N+1-terminal.json"),
            serde_json::to_vec_pretty(&evidence).unwrap(),
        )
        .unwrap();
    }
    println!("{evidence}");
    actual.request(ClientRequest::Shutdown).unwrap();
    ordinary.request(ClientRequest::Shutdown).unwrap();
    target.wait();
    continuous.wait();
}
