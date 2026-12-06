#[test]
#[ignore = "requires retained N+1 package and observes the full 60-second production idle window"]
fn production_idle_and_retained_n_plus_one_read_the_same_encrypted_pages() {
    let package = std::path::PathBuf::from(std::env::var_os("LYREL_ROLLBACK_N1").unwrap());
    let state = fixture_state();
    let mut source = start(state.path(), None, false, true);
    let (mut current, terminal, pid) = open_fixture(state.path(), true);
    input(&mut current, "line\n");
    wait_visible(&mut current, |client| client.text().contains("line-done"));
    let from = Instant::now();
    let index = until(Duration::from_secs(66), || {
        assert!(
            from.elapsed().as_secs() >= 58 || files(state.path()).is_empty(),
            "cold file appeared before idle"
        );
        std::thread::sleep(Duration::from_millis(150));
        index(state.path(), terminal).1.filter(|index| {
            index
                .pages
                .iter()
                .map(|p| usize::from(p.rows))
                .sum::<usize>()
                >= 88
        })
    });
    let elapsed = from.elapsed();
    assert!(elapsed.as_secs() >= 59);
    let mut all = std::collections::BTreeMap::<u64, String>::new();
    for item in walk(&mut current, terminal) {
        let HistoryItem::Row(row) = item else {
            panic!("unexpected gap")
        };
        let text = all.entry(row.start.anchor).or_default();
        text.extend(
            row.runs
                .iter()
                .flat_map(|run| run.cells.iter().map(String::as_str)),
        );
    }
    let (anchor, selected) = all.iter().find(|(_, line)| line.contains(HIT)).unwrap();
    assert_eq!(selected, &long_line());
    let public_ranges = index
        .pages
        .iter()
        .map(|p| (p.first, p.end, p.rows))
        .collect::<Vec<_>>();
    source.0.kill().unwrap();
    source.0.wait().unwrap();
    let mut reader = Runtime(
        Command::new(package.join("lyrel-runtime"))
            .arg(state.path())
            .arg(package.join("lyrel-holder"))
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut client = await_client(state.path());
    client.attach(terminal, WIDE).unwrap();
    assert_eq!(client.screen().unwrap().precision, Precision::Exact);
    assert_eq!(client.screen().unwrap().process, Process::Running { pid });
    let count = index
        .pages
        .iter()
        .map(|page| u64::from(page.rows))
        .sum::<u64>();
    let mut end = count;
    let mut rows = Vec::new();
    while end != 0 {
        let ClientResponse::History { rows: page, .. } = client
            .request(ClientRequest::History {
                before: end,
                limit: 64,
            })
            .unwrap()
        else {
            panic!("expected N+1 history")
        };
        end = page.first().unwrap().anchor;
        rows.push(page);
    }
    let rows = rows.into_iter().rev().flatten().collect::<Vec<_>>();
    assert_eq!(rows.len(), count as usize);
    let raw = rows
        .iter()
        .flat_map(|row| {
            row.runs
                .iter()
                .flat_map(|run| run.cells.iter().map(String::as_str))
        })
        .collect::<String>();
    assert!(raw.contains(&long_line()));
    let terminal_json = serde_json::to_string(&terminal).unwrap();
    let mut retained_client = Command::new(package.join("lyrel-client"))
        .arg(state.path())
        .arg("attach")
        .arg(terminal_json)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    retained_client
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"/history\n/history\n/history\n/quit\n")
        .unwrap();
    let output = retained_client.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("diagnost"));
    client.request(ClientRequest::TakeControl).unwrap();
    client
        .request(ClientRequest::Input(b"fresh\n".to_vec()))
        .unwrap();
    await_text(&mut client, &format!("fresh:{pid}"));
    println!(
        "idle={elapsed:?} original_pid={pid} N+2 logical anchor={anchor}, hit=1190, ranges={public_ranges:?}; N+1 exact cold rows=0..{count}"
    );
    client.request(ClientRequest::Shutdown).unwrap();
    reader.wait();
}
