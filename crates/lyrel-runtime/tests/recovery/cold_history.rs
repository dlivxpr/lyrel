#![cfg(any(unix, windows))]

use super::*;
use lyrel_client::{PushClient, PushNotice};
use lyrel_wire::push::{Control, HISTORY_BYTES, HistoryItem, HistoryRequest};
use lyrel_wire::push::{HistoryLoss, HistoryPoint};
use lyrel_wire::terminal::Terminal;
use std::io::{BufRead, Read, Write};

const WIDE: Size = Size { cols: 120, rows: 8 };
const NARROW: Size = Size { cols: 80, rows: 8 };
const HIT: &str = "diagnostic-wrap-search-hit";

fn long_line() -> String {
    let mut line = "0123456789".repeat(1040);
    line.push_str("END");
    line.replace_range(1190..1190 + HIT.len(), HIT);
    line
}

#[test]
#[ignore = "started inside the isolated PTY by the cold history tests"]
fn foreground() {
    #[cfg(unix)]
    assert!(
        Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success()
    );
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
        };
        // SAFETY: the test process owns its console input handle.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT);
            }
        }
    }
    let pid = std::process::id();
    let mut out = std::io::stdout().lock();
    writeln!(out, "ready:{pid}\r").unwrap();
    out.flush().unwrap();
    let mut input = std::io::stdin().lock();
    let mut line = String::new();
    let mut replies = 0;
    while input.read_line(&mut line).unwrap() != 0 {
        match line.trim_end() {
            "line" => {
                write!(out, "{}\r\n{}", long_line(), "\r\n".repeat(9)).unwrap();
                write!(out, "line-done").unwrap();
            }
            "records" => {
                for row in 0..235 {
                    write!(out, "log-{row:04}-fixture\r\n").unwrap();
                }
                write!(out, "records-done").unwrap();
            }
            "overflow" => {
                for row in 0..2300 {
                    write!(out, "quota-{row:04}\r\n").unwrap();
                }
                write!(out, "overflow-done").unwrap();
            }
            "expire-output" => {
                let padding = b"\x1b[0m".repeat(1024);
                for _ in 0..12 {
                    out.write_all(&padding).unwrap();
                    out.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(10));
                }
                write!(out, "\r\noutput-expired").unwrap();
            }
            "prepare-quota" => {
                for row in 0..2080 {
                    write!(out, "promised-{row:04} {}\r\n", "0123456789".repeat(7)).unwrap();
                }
                write!(out, "quota-ready").unwrap();
            }
            command if command.starts_with("roll-") => {
                let count = command[5..].parse::<usize>().unwrap();
                for row in 0..count {
                    write!(out, "rolling-{row:04} {}\r\n", "abcdef".repeat(10)).unwrap();
                    if row % 12 == 0 {
                        out.flush().unwrap();
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                for frame in 0..120 {
                    write!(out, "\rroll-done:{frame:03}").unwrap();
                    out.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            "flood" => {
                let batch = b"\x1b[0m".repeat(4096);
                for _ in 0..70 {
                    out.write_all(&batch).unwrap();
                    out.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(6));
                }
                write!(out, "\r\nflood-done").unwrap();
            }
            "split" => out.write_all(b"\r\nCUT:\xe4").unwrap(),
            "complete" => out.write_all(b"\xb8\xad!\r\n").unwrap(),
            "query" => {
                out.write_all(b"\x1b[c").unwrap();
                out.flush().unwrap();
                let expected = *b"\x1b[?62;4;6;22;52c";
                let mut reply = [0; 16];
                input.read_exact(&mut reply).unwrap();
                assert_eq!(reply, expected);
                replies += 1;
                write!(out, "\r\nreply:{replies}").unwrap();
            }
            "fresh" => write!(out, "\r\nfresh:{pid}").unwrap(),
            "private" => {
                write!(out, "\r\ntext-privacy-609-KVF4H9JD\r\n\x1b_Ga=T,f=32,s=8,v=1,i=609,q=2,C=1;aW1hZ2UtcHJpdmFjeS02MDktS1ZGNEg5SkQwMDAwMDA=\x1b\\\r\nprivacy-ready").unwrap();
            }
            "surface" => write!(
                out,
                "\x1b_t;surface-privacy-609-KVF4H9JD\x1b\\\r\nsurface-ready"
            )
            .unwrap(),
            command if command.starts_with("quota") => {
                let batch = &command[5..];
                writeln!(out, "\r").unwrap();
                for row in 0..1800 {
                    write!(out, "disk-quota-{batch}-{row:04}\r\n").unwrap();
                }
                write!(out, "quota-done-{batch}").unwrap();
            }
            other => panic!("unknown fixture input {other:?}"),
        }
        out.flush().unwrap();
        line.clear();
    }
}

fn launch() -> Launch {
    Launch {
        argv: vec![
            std::env::current_exe().unwrap().display().to_string(),
            "--exact".into(),
            "cold_history::foreground".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ],
        cwd: None,
        size: WIDE,
    }
}

fn open_fixture(state: &Path, disk: bool) -> (PushClient, Terminal, u32) {
    let mut control = await_client(state);
    let request = if disk {
        ClientRequest::OpenWithDiskHistory(launch())
    } else {
        ClientRequest::Open(launch())
    };
    let ClientResponse::Opened(terminal) = control.request(request).unwrap() else {
        panic!("expected a foreground process")
    };
    let mut client = PushClient::connect(state).unwrap();
    client.attach(terminal, WIDE, None).unwrap();
    wait_visible(&mut client, |c| c.text().contains("ready:"));
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground unavailable")
    };
    client.request(ClientRequest::TakeControl).unwrap();
    (client, terminal, pid)
}

fn wait_visible(client: &mut PushClient, expected: impl Fn(&PushClient) -> bool) {
    let until = Instant::now() + Duration::from_secs(8);
    while !expected(client) {
        match client.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
            Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
            _ => {}
        }
        assert!(
            Instant::now() < until,
            "unexpected viewport {:?}",
            client.text()
        );
    }
}

fn input(client: &mut PushClient, text: &str) {
    assert_eq!(
        client
            .request(ClientRequest::Input(text.as_bytes().to_vec()))
            .unwrap(),
        ClientResponse::Written(lyrel_wire::terminal::WriteOutcome::Applied),
    );
}

include!("group_history.rs");

#[test]
fn pulsed_history_pages_preserve_a_long_line_across_resize() {
    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let (mut client, terminal, _) = open_fixture(state.path(), false);
    input(&mut client, "line\n");
    wait_visible(&mut client, |c| c.text().contains("line-done"));
    let hit = client.find_history(terminal, HIT).unwrap().unwrap();
    assert_eq!(hit.first.grapheme, 1190);
    assert_eq!(client.history_selection_text(hit).unwrap(), HIT);
    let request = HistoryRequest {
        terminal,
        before: None,
        rows: 64,
        bytes: 10_000,
    };
    let mut pages = Vec::new();
    let mut before = None;
    let mut measurements = Vec::new();
    loop {
        let page = client
            .history_page(HistoryRequest { before, ..request })
            .unwrap();
        let next = page.next;
        let count = page.items.len();
        let encoded = serde_json::to_vec(&Control::History(page)).unwrap();
        assert!(count <= usize::from(request.rows) && encoded.len() <= request.bytes as usize);
        measurements.push((count, encoded.len()));
        let Control::History(page) = serde_json::from_slice(&encoded).unwrap() else {
            unreachable!()
        };
        assert!(page.truncated.is_none());
        pages.push(page.items);
        if pages.len() == 1 {
            client.request(ClientRequest::Resize(NARROW)).unwrap();
            wait_visible(&mut client, |c| c.screen().unwrap().size == NARROW);
        }
        let Some(next) = next else { break };
        assert!(before.is_none_or(|before| next < before));
        before = Some(next);
        assert!(pages.len() < 32);
    }
    let mut choices = std::collections::BTreeMap::<u64, String>::new();
    for item in pages.into_iter().rev().flatten() {
        let HistoryItem::Row(row) = item else {
            panic!("unexpected history gap")
        };
        let line = choices.entry(row.start.anchor).or_default();
        assert_eq!(line.chars().count() as u64, row.start.grapheme);
        line.extend(
            row.runs
                .iter()
                .flat_map(|run| run.cells.iter().map(String::as_str)),
        );
        assert_eq!(line.chars().count() as u64, row.end_grapheme);
    }
    let (anchor, recovered) = choices.iter().find(|(_, line)| line.contains(HIT)).unwrap();
    assert_eq!(recovered.trim_end(), long_line());
    assert_eq!(recovered.find(HIT), Some(1190));
    assert_eq!(client.history_selection_text(hit).unwrap(), HIT);
    println!("pagination anchor={anchor}, hit=1190, graphemes=10403, pages={measurements:?}");
    assert!(measurements.len() > 2);
    let wrong = Terminal {
        generation: uuid::Uuid::new_v4(),
        ..terminal
    };
    assert!(
        client
            .history_page(HistoryRequest {
                terminal: wrong,
                bytes: HISTORY_BYTES,
                ..request
            })
            .is_err()
    );
    client.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

fn walk(client: &mut PushClient, terminal: Terminal) -> Vec<HistoryItem> {
    let mut before = None;
    let mut entries = Vec::new();
    loop {
        let page = client
            .history_page(HistoryRequest {
                terminal,
                before,
                rows: 64,
                bytes: HISTORY_BYTES,
            })
            .unwrap();
        entries.push(page.items);
        let Some(next) = page.next else { break };
        assert!(before.is_none_or(|before| next < before));
        before = Some(next);
        assert!(entries.len() < 128);
    }
    entries.into_iter().rev().flatten().collect()
}

fn anchor_of(items: &[HistoryItem], needle: &str) -> HistoryPoint {
    items
        .iter()
        .find_map(|item| match item {
            HistoryItem::Row(row)
                if row
                    .runs
                    .iter()
                    .flat_map(|run| &run.cells)
                    .map(String::as_str)
                    .collect::<String>()
                    .contains(needle) =>
            {
                Some(row.start)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {needle}"))
}

#[test]
fn ordinary_eviction_names_the_lost_prefix_and_earliest_readable_anchor() {
    let state = fixture_state();
    // Keep the entire fixture stream in the Holder journal, even if the PTY
    // delivers small reads. An output gap would reset the Runtime's grid.
    let mut runtime = Runtime(
        Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state.path())
            .env("LYREL_NEXT_EVENT_BYTES", "4194304")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let (mut client, terminal, _) = open_fixture(state.path(), false);
    input(&mut client, "records\n");
    wait_visible(&mut client, |c| c.text().contains("records-done"));
    let original = walk(&mut client, terminal);
    let lost = anchor_of(&original, "log-0000-fixture");
    let HistoryItem::Row(first) = &original[0] else {
        panic!("unexpected gap")
    };
    input(&mut client, "overflow\n");
    wait_visible(&mut client, |c| c.text().contains("overflow-done"));
    let screen = client.screen().unwrap();
    assert_eq!(screen.precision, lyrel_wire::terminal::Precision::Exact);
    assert_eq!(screen.retained_output.unwrap().first, 0);
    let page = client
        .history_page(HistoryRequest {
            terminal,
            before: None,
            rows: 8,
            bytes: HISTORY_BYTES,
        })
        .unwrap();
    let truncated = page.truncated.expect("quota loss");
    assert_eq!(truncated.reason, HistoryLoss::Quota);
    assert_eq!(truncated.first, first.start);
    assert!((truncated.first..truncated.end).contains(&lost));
    let all = walk(&mut client, terminal);
    let HistoryItem::Row(earliest) = &all[0] else {
        panic!("expected a readable first row")
    };
    assert_eq!(page.earliest, Some(earliest.start));
    assert_eq!(truncated.end, earliest.start);
    println!(
        "ordinary quota {:?}..{:?}, earliest={:?}",
        truncated.first, truncated.end, earliest.start
    );
    client.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

#[path = "cold_privacy.rs"]
mod privacy;

#[cfg(feature = "cold-test-hooks")]
mod swap {
    use super::*;
    use lyrel_transport::{Endpoint, PRIVATE};
    use lyrel_wire::holder::{ColdIndex, Request, Response, VERSION_V2, Writer};
    use lyrel_wire::terminal::Precision;

    fn start(state: &Path, pause: Option<&str>, lose_reply: bool, real_idle: bool) -> Runtime {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"));
        command
            .arg(state)
            .env(
                "LYREL_NEXT_EVENT_BYTES",
                if pause.is_some_and(|point| point != "after-page-write") {
                    "32768"
                } else {
                    "262144"
                },
            )
            .stdout(Stdio::null());
        if !real_idle {
            command.env("LYREL_NEXT_COLD_TEST_IDLE_MS", "800");
        }
        if let Some(point) = pause {
            command.env("LYREL_NEXT_COLD_TEST_PAUSE", point);
        }
        if lose_reply {
            command.env("LYREL_NEXT_COLD_TEST_LOSE_REPLY", "1");
        }
        Runtime(command.spawn().unwrap())
    }

    fn holder(state: &Path, terminal: Terminal) -> (lyrel_transport::Wire, Writer) {
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state.join("terminal-catalog-v1.json")).unwrap())
                .unwrap();
        let entry = record["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| {
                serde_json::from_value::<Terminal>(entry["terminal"].clone()).unwrap() == terminal
            })
            .unwrap();
        let endpoint: Endpoint = serde_json::from_value(entry["holder_v2"].clone()).unwrap();
        let owner = serde_json::from_value(record["owner"].clone()).unwrap();
        let mut wire = endpoint.connect(VERSION_V2, PRIVATE).unwrap();
        wire.send(&Request::Owner { owner }).unwrap();
        let Response::Claimed { writer, .. } = wire.recv().unwrap() else {
            panic!("expected Holder owner")
        };
        (wire, writer)
    }

    fn index(state: &Path, terminal: Terminal) -> (Writer, Option<ColdIndex>) {
        let (mut wire, writer) = holder(state, terminal);
        wire.send(&Request::ReadRecovery { writer }).unwrap();
        let Response::Recovery(recovery) = wire.recv().unwrap() else {
            panic!("missing Holder index")
        };
        (writer, recovery.cold)
    }

    fn until<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + timeout;
        loop {
            if let Some(result) = check() {
                return result;
            }
            assert!(Instant::now() < end, "cold fixture timed out");
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn files(state: &Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(state)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "page"))
            .collect()
    }

    fn connect(state: &Path, terminal: Terminal) -> PushClient {
        await_client(state);
        let mut client = PushClient::connect(state).unwrap();
        client.attach(terminal, WIDE, None).unwrap();
        wait_visible(&mut client, |client| client.screen().is_some());
        client
    }

    #[test]
    fn handover_aborts_if_promised_cold_history_becomes_unreadable() {
        use lyrel_wire::holder::Position;

        let state = fixture_state();
        let mut source = Runtime(
            Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
                .arg(state.path())
                .env("LYREL_NEXT_COLD_TEST_IDLE_MS", "100")
                .env("LYREL_NEXT_HANDOVER_TEST_WAIT", "1")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let (mut client, terminal, pid) = open_fixture(state.path(), true);
        input(&mut client, "records\n");
        wait_visible(&mut client, |client| client.text().contains("records-done"));
        let (writer, cold) = until(Duration::from_secs(8), || {
            let (writer, index) = index(state.path(), terminal);
            index.map(|index| (writer, index))
        });
        assert!(
            client
                .find_history(terminal, "log-0020-fixture")
                .unwrap()
                .is_some()
        );
        let path = state.path().join(cold.pages[0].file_name());
        let mut coordinator = await_client(state.path());
        let result = std::thread::scope(|scope| {
            let handover = scope.spawn(|| coordinator.request(ClientRequest::Handover).unwrap());
            let (mut wire, _) = holder(state.path(), terminal);
            until(Duration::from_secs(8), || {
                wire.send(&Request::Read {
                    from: Position {
                        next_needed: u64::MAX,
                        last_resize: u64::MAX,
                    },
                })
                .unwrap();
                let Response::Read { evidence, .. } = wire.recv().unwrap() else {
                    panic!("expected Holder evidence");
                };
                evidence.pinned.then_some(())
            });
            std::fs::remove_file(path).unwrap();
            std::fs::write(state.path().join("group-fixture-continue"), []).unwrap();
            handover.join().unwrap()
        });
        let ClientResponse::HandoverBlocked { blockers } = result else {
            panic!("promised cold history loss must stop handover: {result:?}");
        };
        assert_eq!(blockers.len(), 1);
        assert_eq!(blockers[0].terminal, terminal);
        assert_eq!(holder(state.path(), terminal).1, writer);
        input(&mut client, "query\n");
        wait_visible(&mut client, |client| client.text().contains("reply:1"));
        assert_eq!(client.screen().unwrap().process, Process::Running { pid });
        client.request(ClientRequest::Shutdown).unwrap();
        source.wait();
    }

    #[test]
    fn query_reaches_original_process_once_if_source_crashes_after_handover_decision() {
        let state = fixture_state();
        let marker = state.path().join("query-queued");
        let mut source = Runtime(
            Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
                .arg(state.path())
                .env("LYREL_NEXT_DEFER_QUERY_REPLY", &marker)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let (mut client, terminal, pid) = open_fixture(state.path(), false);
        input(&mut client, "query\n");
        until(Duration::from_secs(8), || marker.exists().then_some(()));
        let mut coordinator = await_client(state.path());
        assert!(matches!(
            coordinator.request(ClientRequest::Handover).unwrap(),
            ClientResponse::Transferred { .. }
        ));
        let _ = source.0.kill();
        let _ = source.0.wait().unwrap();
        let mut successor = start(state.path(), None, false, false);
        let mut resumed = connect(state.path(), terminal);
        wait_visible(&mut resumed, |client| client.text().contains("reply:1"));
        assert_eq!(resumed.screen().unwrap().process, Process::Running { pid });
        resumed.request(ClientRequest::TakeControl).unwrap();
        input(&mut resumed, "query\n");
        wait_visible(&mut resumed, |client| client.text().contains("reply:2"));
        resumed.request(ClientRequest::Shutdown).unwrap();
        successor.wait();
    }

    #[test]
    fn crash_at_each_cold_boundary_recovers_original_history_and_keeps_writing() {
        for point in [
            "after-page-write",
            "after-index-commit",
            "after-resident-release",
        ] {
            let state = fixture_state();
            let mut source = start(state.path(), Some(point), false, false);
            let (mut client, terminal, pid) = open_fixture(state.path(), true);
            input(&mut client, "records\n");
            wait_visible(&mut client, |c| c.text().contains("records-done"));
            let before = anchor_of(&walk(&mut client, terminal), "log-0100-fixture");
            let selected = client
                .find_history(terminal, "log-0100-fixture")
                .unwrap()
                .unwrap();
            assert_eq!(selected.first, before);
            let expired = if point != "after-page-write" {
                let byte_head = client.screen().unwrap().retained_output.unwrap().end;
                input(&mut client, "expire-output\n");
                wait_visible(&mut client, |c| c.text().contains("output-expired"));
                let (mut wire, _) = holder(state.path(), terminal);
                wire.send(&Request::Read {
                    from: lyrel_wire::holder::Position {
                        next_needed: u64::MAX,
                        last_resize: u64::MAX,
                    },
                })
                .unwrap();
                let Response::Read { evidence, .. } = wire.recv().unwrap() else {
                    panic!("expected Holder journal evidence")
                };
                assert!(evidence.first_kept.next_needed > byte_head);
                assert!(
                    !state
                        .path()
                        .join(format!("terminal-checkpoint-{}-v1.json", terminal.id))
                        .exists()
                );
                Some(evidence.first_kept.next_needed)
            } else {
                None
            };
            until(Duration::from_secs(8), || {
                std::fs::read_to_string(state.path().join("cold-fixture-paused"))
                    .ok()
                    .filter(|value| value == point)
            });
            let (writer, committed) = index(state.path(), terminal);
            assert_eq!(committed.is_none(), point == "after-page-write");
            if let Some(index) = &committed {
                let stored = lyrel_vt::Position::from(before).into();
                assert!(
                    index
                        .pages
                        .iter()
                        .any(|page| (page.first..page.end).contains(&stored))
                );
                println!(
                    "{point} Holder first retained byte {} is after selected output",
                    expired.unwrap()
                );
            }
            let created = files(state.path());
            assert!(created.len() >= 3);
            for file in &created {
                assert!(
                    !std::fs::read(file)
                        .unwrap()
                        .windows(b"log-0100-fixture".len())
                        .any(|bytes| bytes == b"log-0100-fixture")
                );
            }
            source.0.kill().unwrap();
            assert!(!source.0.wait().unwrap().success());
            let mut target = start(state.path(), None, false, false);
            let mut client = connect(state.path(), terminal);
            assert_eq!(client.screen().unwrap().process, Process::Running { pid });
            assert_eq!(client.screen().unwrap().precision, Precision::Exact);
            assert_eq!(
                anchor_of(&walk(&mut client, terminal), "log-0100-fixture"),
                before
            );
            assert_eq!(
                client.history_selection_text(selected).unwrap(),
                "log-0100-fixture"
            );
            client.request(ClientRequest::TakeControl).unwrap();
            input(&mut client, "fresh\n");
            wait_visible(&mut client, |c| c.text().contains(&format!("fresh:{pid}")));
            input(&mut client, "records\n");
            wait_visible(&mut client, |c| {
                c.text().ends_with("records-done\n") || c.text().contains("records-done")
            });
            let (same_writer, successor) = until(Duration::from_secs(8), || {
                let (writer, next) = index(state.path(), terminal);
                next.filter(|index| {
                    committed
                        .as_ref()
                        .is_none_or(|old| index.generation > old.generation)
                })
                .map(|index| (writer, index))
            });
            assert_eq!(same_writer, writer);
            assert!(
                successor
                    .pages
                    .windows(2)
                    .all(|pair| pair[0].end <= pair[1].first)
            );
            let previous_key = committed
                .as_ref()
                .map_or(1, |old| old.keys.last().unwrap().generation);
            assert!(successor.keys.last().unwrap().generation > previous_key);
            assert_eq!(
                successor
                    .pages
                    .iter()
                    .map(|p| (p.key_generation, p.nonce))
                    .collect::<std::collections::BTreeSet<_>>()
                    .len(),
                successor.pages.len()
            );
            let ranges: Vec<_> = successor.pages.iter().map(|p| (p.first, p.end)).collect();
            println!(
                "{point} pid={pid} before={before:?} staged={} committed={} next={} writer-epoch={} ranges={ranges:?}",
                created.len(),
                committed.map_or(0, |i| i.generation),
                successor.generation,
                writer.epoch
            );
            client.request(ClientRequest::Shutdown).unwrap();
            target.wait();
        }
    }

    #[test]
    fn lost_commit_reply_reconciles_and_corrupt_middle_page_reports_exact_gap() {
        let state = fixture_state();
        let mut runtime = start(state.path(), None, true, false);
        let (mut client, terminal, _) = open_fixture(state.path(), true);
        input(&mut client, "records\n");
        wait_visible(&mut client, |c| c.text().contains("records-done"));
        let before = walk(&mut client, terminal);
        let older = anchor_of(&before, "log-0020-fixture");
        let newer = anchor_of(&before, "log-0200-fixture");
        let index = until(Duration::from_secs(8), || index(state.path(), terminal).1);
        let page = &index.pages[1];
        let first = lyrel_vt::Position::from(page.first).into();
        let end = lyrel_vt::Position::from(page.end).into();
        assert!(older < first && end <= newer);
        let path = state.path().join(page.file_name());
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[7] ^= 0x80;
        std::fs::write(path, bytes).unwrap();
        until(Duration::from_secs(8), || {
            let reply = client
                .history_page(HistoryRequest {
                    terminal,
                    before: Some(end),
                    rows: 1,
                    bytes: HISTORY_BYTES,
                })
                .unwrap();
            matches!(reply.items.as_slice(), [HistoryItem::Gap(gap)] if gap.first == first && gap.end == end).then_some(())
        });
        let after = walk(&mut client, terminal);
        let damaged = after
            .iter()
            .find_map(|item| match item {
                HistoryItem::Gap(gap) if gap.reason == HistoryLoss::DamagedPage => Some(gap),
                _ => None,
            })
            .expect("damaged page must be reported");
        assert_eq!((damaged.first, damaged.end), (first, end));
        assert_eq!(anchor_of(&after, "log-0020-fixture"), older);
        assert_eq!(anchor_of(&after, "log-0200-fixture"), newer);
        println!(
            "lost ack generation={} damaged={damaged:?} adjacent={older:?},{newer:?}",
            index.generation
        );
        client.request(ClientRequest::Shutdown).unwrap();
        runtime.wait();
    }

    #[test]
    fn rolling_disk_quota_evicts_only_the_oldest_committed_ranges() {
        let state = fixture_state();
        let mut runtime = start(state.path(), None, false, false);
        let (mut client, terminal, _) = open_fixture(state.path(), true);
        let mut previous = 0;
        for batch in 0..5 {
            input(&mut client, &format!("quota{batch}\n"));
            wait_visible(&mut client, |c| {
                c.text().contains(&format!("quota-done-{batch}"))
            });
            let index = until(Duration::from_secs(8), || {
                index(state.path(), terminal).1.filter(|index| {
                    index.generation > previous
                        && index
                            .pages
                            .last()
                            .is_some_and(|page| page.end.anchor > (batch + 1) * 1800 - 20)
                })
            });
            previous = index.generation;
        }
        let (_, Some(index)) = index(state.path(), terminal) else {
            panic!("expected a cold index")
        };
        let count = index
            .pages
            .iter()
            .map(|page| usize::from(page.rows))
            .sum::<usize>();
        assert!(count <= 8192);
        let page = client
            .history_page(HistoryRequest {
                terminal,
                before: None,
                rows: 4,
                bytes: HISTORY_BYTES,
            })
            .unwrap();
        let truncated = page.truncated.expect("expected rolling disk eviction");
        assert_eq!(truncated.reason, HistoryLoss::Quota);
        let first = lyrel_vt::Position::from(index.pages.first().unwrap().first);
        assert_eq!(truncated.end, first.into());
        assert_eq!(page.earliest, Some(truncated.end));
        assert!(
            client
                .find_history(terminal, "disk-quota-0-0000")
                .unwrap()
                .is_none()
        );
        let recent = client
            .find_history(terminal, "disk-quota-4-1500")
            .unwrap()
            .unwrap();
        assert_eq!(
            client.history_selection_text(recent).unwrap(),
            "disk-quota-4-1500"
        );
        println!(
            "disk quota count={count} truncated={truncated:?} recent={:?}",
            recent.first
        );
        client.request(ClientRequest::Shutdown).unwrap();
        runtime.wait();
    }

    #[test]
    fn startup_preserves_unenumerated_cold_pages_during_drain() {
        use lyrel_transport::{DRAINING_ENDPOINT, DrainingEndpoint};

        let state = super::super::recovery::fixture_state();
        let mut source = start(state.path(), None, false, false);
        let (mut client, terminal, pid) = open_fixture(state.path(), true);
        input(&mut client, "line\n");
        wait_visible(&mut client, |client| client.text().contains("line-done"));
        let cold = until(Duration::from_secs(8), || index(state.path(), terminal).1);
        let selection = client.find_history(terminal, HIT).unwrap().unwrap();
        let endpoint = Endpoint::runtime(state.path()).unwrap();
        source.0.kill().unwrap();
        source.0.wait().unwrap();
        let catalog = state.path().join("terminal-catalog-v1.json");
        let original = std::fs::read(&catalog).unwrap();
        let mut active: serde_json::Value = serde_json::from_slice(&original).unwrap();
        active["entries"] = serde_json::json!([]);
        std::fs::write(&catalog, serde_json::to_vec(&active).unwrap()).unwrap();
        let draining = state.path().join(DRAINING_ENDPOINT);
        std::fs::write(
            &draining,
            serde_json::to_vec(&DrainingEndpoint {
                endpoint,
                terminals: vec![terminal],
                connections: Vec::new(),
            })
            .unwrap(),
        )
        .unwrap();

        // The successor cannot enumerate the predecessor's drain catalogue.
        let mut successor = start(state.path(), None, false, false);
        await_client(state.path());
        let bytes: u32 = cold
            .pages
            .iter()
            .map(|page| {
                let actual = std::fs::metadata(state.path().join(page.file_name()))
                    .unwrap()
                    .len();
                assert_eq!(actual, u64::from(page.ciphertext_len));
                page.ciphertext_len
            })
            .sum();
        successor.0.kill().unwrap();
        successor.0.wait().unwrap();
        std::fs::remove_file(draining).unwrap();
        std::fs::write(catalog, original).unwrap();

        let mut resumed = start(state.path(), None, false, false);
        let mut client = connect(state.path(), terminal);
        assert_eq!(client.screen().unwrap().process, Process::Running { pid });
        assert_eq!(client.history_selection_text(selection).unwrap(), HIT);
        client.request(ClientRequest::TakeControl).unwrap();
        input(&mut client, "fresh\n");
        wait_visible(&mut client, |client| {
            client.text().contains(&format!("fresh:{pid}"))
        });
        println!(
            "draining cold pages={}, ciphertext_bytes={bytes}, original PID={pid}, selection={:?}",
            cold.pages.len(),
            selection.first
        );
        client.request(ClientRequest::Shutdown).unwrap();
        resumed.wait();
    }

    include!("cold_retained.rs");
}
