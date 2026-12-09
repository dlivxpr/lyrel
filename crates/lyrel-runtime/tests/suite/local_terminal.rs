use lyrel_client::Client;
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Process, Size};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "../recovery/push_transport.rs"]
mod push_transport;

#[path = "../recovery/scenarios.rs"]
mod recovery;

#[path = "../recovery/cold_history.rs"]
mod cold_history;

#[path = "../recovery/streamed_save.rs"]
mod streamed_save;

#[cfg(target_os = "linux")]
#[path = "../recovery/image_transport.rs"]
mod image_transport;

struct Runtime(Child);

impl Runtime {
    fn start(state: &Path) -> Self {
        Self::start_with_event_bytes(state, 32768)
    }

    fn start_with_event_bytes(state: &Path, event_bytes: usize) -> Self {
        crate::ensure_sibling_binaries();
        Self(
            Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
                .arg(state)
                .stdout(Stdio::null())
                .env("LYREL_RUNTIME_EVENT_BYTES", event_bytes.to_string())
                .spawn()
                .unwrap(),
        )
    }

    fn with_limit(state: &Path, limit: usize) -> Self {
        crate::ensure_sibling_binaries();
        Self(
            Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
                .arg(state)
                .env("LYREL_RUNTIME_HOLDER_LIMIT", limit.to_string())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    fn wait(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                assert!(status.success(), "Runtime exited {status}");
                return;
            }
            assert!(Instant::now() < deadline, "Runtime failed to stop");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn await_client(state: &Path) -> Client {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match Client::connect(state) {
            Ok(client) => return client,
            Err(error) => assert!(Instant::now() < deadline, "{error:#}"),
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

struct FixtureState {
    _sandbox: tempfile::TempDir,
    root: std::path::PathBuf,
}

impl FixtureState {
    fn path(&self) -> &Path {
        &self.root
    }
}

fn fixture_state() -> FixtureState {
    crate::ensure_sibling_binaries();
    let sandbox = tempfile::Builder::new()
        .prefix("lyrel-runtime-test-")
        .tempdir()
        .unwrap();
    let root = sandbox.path().join("next-state");
    FixtureState {
        _sandbox: sandbox,
        root,
    }
}

fn command() -> Vec<String> {
    #[cfg(unix)]
    return ["/bin/sh", "-c", r#"printf 'original:%s\n' "$$"; while IFS= read -r line; do printf 'reply:%s:%s\n' "$$" "$line"; done"#].map(str::to_owned).to_vec();
    #[cfg(windows)]
    return ["pwsh.exe", "-NoLogo", "-NoProfile", "-Command", r#"[Console]::WriteLine("original:$PID"); while ($null -ne ($line = [Console]::ReadLine())) { [Console]::WriteLine(('reply:{0}:{1}' -f $PID, $line)) }"#].map(str::to_owned).to_vec();
}

#[cfg(unix)]
#[path = "../compact_grid/mod.rs"]
mod compact_grid;

#[test]
fn simultaneous_opens_start_two_independent_foreground_processes() {
    let state = recovery::fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut first = await_client(state.path());
    let mut second = await_client(state.path());
    let gate = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            gate.wait();
            open(&mut first, command())
        });
        gate.wait();
        let b = open(&mut second, command());
        (a.join().unwrap(), b)
    });
    assert_ne!(a, b);
    let mut pids = Vec::new();
    for (client, id, label) in [(&mut first, a, "first"), (&mut second, b, "second")] {
        client.attach(id, SIZE).unwrap();
        client.request(ClientRequest::TakeControl).unwrap();
        let Process::Running { pid } = client.screen().unwrap().process else {
            panic!("foreground unavailable");
        };
        send(client, label);
        await_text(client, &format!("reply:{pid}:{label}"));
        pids.push(pid);
    }
    assert_ne!(pids[0], pids[1]);
    first.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

#[test]
fn original_foreground_responds_after_runtime_replacement() {
    let state = fixture_state();
    let mut source = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let size = Size { cols: 80, rows: 24 };
    let exe = Path::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
        .with_file_name(format!("lyrel-client{}", std::env::consts::EXE_SUFFIX));
    let opened = Command::new(exe)
        .arg(state.path())
        .arg("open")
        .args(command())
        .output()
        .unwrap();
    assert!(
        opened.status.success(),
        "{}",
        String::from_utf8_lossy(&opened.stderr)
    );
    let terminal = serde_json::from_slice(&opened.stdout).unwrap();
    client.attach(terminal, size).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground not running")
    };
    await_text(&mut client, &format!("original:{pid}"));
    drop(client);

    let mut coordinator = await_client(state.path());
    assert!(matches!(
        coordinator.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    let mut target = Runtime::start(state.path());
    let mut returning = await_client(state.path());
    returning.attach(terminal, size).unwrap();
    assert_eq!(
        returning.screen().unwrap().process,
        Process::Running { pid }
    );
    assert!(!returning.screen().unwrap().controlling);
    returning.request(ClientRequest::TakeControl).unwrap();
    returning
        .request(ClientRequest::Input(b"fresh\r".to_vec()))
        .unwrap();
    await_text(&mut returning, &format!("reply:{pid}:fresh"));
    assert_eq!(returning.text().matches("original:").count(), 1);
    returning.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

#[test]
fn explicit_hibernation_stops_original_and_wakes_with_saved_history() {
    let state = fixture_state();
    let mut source = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let terminal = open_disk(&mut client, command());
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground not running");
    };
    client.request(ClientRequest::TakeControl).unwrap();
    client
        .request(ClientRequest::Input(b"before-hibernate\r".to_vec()))
        .unwrap();
    let saved = format!("reply:{pid}:before-hibernate");
    await_text(&mut client, &saved);
    assert_eq!(
        client
            .request(ClientRequest::Hibernate(Launch {
                argv: command(),
                cwd: None,
                size: SIZE,
            }))
            .unwrap(),
        ClientResponse::Done
    );
    await_client(state.path())
        .request(ClientRequest::Shutdown)
        .unwrap();
    source.wait();

    let mut target = Runtime::start(state.path());
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    assert!(client.screen().unwrap().hibernated);
    let next = client.request(ClientRequest::Wake { terminal }).unwrap();
    assert_eq!(
        client.request(ClientRequest::Wake { terminal }).unwrap(),
        next
    );
    let ClientResponse::Opened(replacement) = next else {
        panic!("no replacement shell")
    };
    assert_ne!(replacement, terminal);
    client.attach(terminal, SIZE).unwrap();
    let screen = client.screen().unwrap();
    assert_eq!(screen.terminal, replacement);
    let Process::Running { pid: next_pid } = screen.process else {
        panic!("replacement not running")
    };
    assert_ne!(pid, next_pid);
    let ClientResponse::History { rows, .. } = client
        .request(ClientRequest::History {
            before: screen.history.end,
            limit: 64,
        })
        .unwrap()
    else {
        panic!("no history returned")
    };
    assert!(lyrel_client::render(&rows, false).contains(&saved));
    client.request(ClientRequest::TakeControl).unwrap();
    client
        .request(ClientRequest::Input(b"after-wake\r".to_vec()))
        .unwrap();
    await_text(&mut client, &format!("reply:{next_pid}:after-wake"));
    client.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}

#[cfg(windows)]
#[test]
fn restart_finishes_hibernation_when_the_original_holder_is_still_available() {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

    let state = fixture_state();
    let mut source = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let terminal = open_disk(&mut client, command());
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground not running");
    };
    await_text(&mut client, &format!("original:{pid}"));
    // SAFETY: the PID belongs to this fixture's authenticated original foreground.
    let process = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
    assert!(!process.is_null(), "{}", std::io::Error::last_os_error());
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    source.0.kill().unwrap();
    source.0.wait().unwrap();
    // Inject the durable part of Hibernate at the crash boundary immediately
    // before Close. The real Holder still authenticates and owns the original.
    let file = std::fs::File::create(
        state
            .path()
            .join(format!("terminal-hibernation-{}.json", terminal.id)),
    )
    .unwrap();
    let launch = Launch {
        argv: command(),
        cwd: None,
        size: SIZE,
    };
    serde_json::to_writer(&file, &serde_json::json!({"launch": launch, "rows": []})).unwrap();
    file.sync_all().unwrap();
    holder_pid(state.path(), terminal);

    let mut target = Runtime::start(state.path());
    let mut client = await_client(state.path());
    client.attach(terminal, SIZE).unwrap();
    let hibernated = client.screen().unwrap().hibernated;
    // SAFETY: the handle retains the original process object independently of PID reuse.
    let original_stopped = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) };
    let wake = client.request(ClientRequest::Wake { terminal });
    client.request(ClientRequest::Shutdown).unwrap();
    target.wait();
    assert!(hibernated);
    assert_eq!(original_stopped, WAIT_OBJECT_0);
    let ClientResponse::Opened(replacement) = wake.unwrap() else {
        panic!("no replacement shell")
    };
    assert_ne!(replacement, terminal);
}

fn await_text(client: &mut Client, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        client.update().unwrap();
        if client.text().contains(text) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "missing {text:?} from {:?}",
            client.text()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

const SIZE: Size = Size { cols: 80, rows: 24 };

fn open(client: &mut Client, argv: Vec<String>) -> lyrel_wire::terminal::Terminal {
    match client
        .request(ClientRequest::Open(Launch {
            argv,
            cwd: None,
            size: SIZE,
        }))
        .unwrap()
    {
        ClientResponse::Opened(terminal) => terminal,
        other => panic!("terminal did not open: {other:?}"),
    }
}

fn open_disk(client: &mut Client, argv: Vec<String>) -> lyrel_wire::terminal::Terminal {
    let ClientResponse::Opened(terminal) = client
        .request(ClientRequest::OpenWithDiskHistory(Launch {
            argv,
            cwd: None,
            size: SIZE,
        }))
        .unwrap()
    else {
        panic!("disk history terminal failed to open")
    };
    terminal
}

fn send(client: &mut Client, input: &str) {
    let mut bytes = input.as_bytes().to_vec();
    bytes.push(b'\r');
    assert!(matches!(
        client.request(ClientRequest::Input(bytes)).unwrap(),
        ClientResponse::Written(lyrel_wire::terminal::WriteOutcome::Applied)
    ));
}

#[test]
fn observers_page_history_and_take_over_independently() {
    let state = fixture_state();
    let mut runtime = Runtime::with_limit(state.path(), 2);
    let mut first = await_client(state.path());
    let mut observer = await_client(state.path());
    let mut other = await_client(state.path());
    let tracked = open(&mut first, command());
    let unrelated = open(&mut other, command());
    assert_ne!(tracked.id, unrelated.id);
    assert_ne!(tracked.generation, unrelated.generation);
    let error = other
        .request(ClientRequest::Open(Launch {
            argv: command(),
            cwd: None,
            size: SIZE,
        }))
        .unwrap_err();
    assert!(
        error.to_string().contains("Holder quota exhausted"),
        "{error}"
    );
    first.attach(tracked, SIZE).unwrap();
    first.request(ClientRequest::TakeControl).unwrap();
    observer.attach(tracked, SIZE).unwrap();
    other.attach(unrelated, SIZE).unwrap();
    other.request(ClientRequest::TakeControl).unwrap();
    let Process::Running { pid } = first.screen().unwrap().process else {
        panic!("foreground unavailable")
    };
    await_text(&mut first, &format!("original:{pid}"));
    let small = Size { cols: 42, rows: 11 };
    let before_resize = observer.screen().unwrap().rev;
    observer.request(ClientRequest::Resize(small)).unwrap();
    observer.update().unwrap();
    assert_eq!(observer.screen().unwrap().viewport, small);
    assert!(observer.screen().unwrap().rev > before_resize);
    first.update().unwrap();
    assert_eq!(first.screen().unwrap().size, SIZE);
    assert_eq!(observer.screen().unwrap().size, SIZE);
    assert!(
        observer
            .request(ClientRequest::Input(vec![b'x']))
            .unwrap_err()
            .to_string()
            .contains("ReadOnly")
    );
    for number in 0..40 {
        send(&mut first, &format!("line-{number:03}"));
    }
    await_text(&mut first, "line-039");
    observer.update().unwrap();
    let history = observer.screen().unwrap().history;
    let ClientResponse::History { available, rows } = observer
        .request(ClientRequest::History {
            before: history.end,
            limit: 5,
        })
        .unwrap()
    else {
        panic!("no history page")
    };
    assert_eq!(available, history);
    assert_eq!(rows.len(), 5);
    let before = rows[0].anchor;
    let ClientResponse::History { rows, .. } = observer
        .request(ClientRequest::History { before, limit: 5 })
        .unwrap()
    else {
        panic!("no second history page")
    };
    assert_eq!(rows.last().unwrap().anchor + 1, before);
    assert_eq!(observer.rows().len(), usize::from(small.rows));
    observer.request(ClientRequest::TakeControl).unwrap();
    assert!(first.request(ClientRequest::Input(vec![b'x'])).is_err());
    let holder = holder_pid(state.path(), tracked);
    assert_ne!(holder, holder_pid(state.path(), unrelated));
    assert_ne!(holder, pid);
    kill_holder(holder);
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        observer.update().unwrap();
        first.update().unwrap();
        if matches!(
            observer.screen().unwrap().process,
            Process::HolderLost { .. }
        ) && observer.screen().unwrap().process == first.screen().unwrap().process
        {
            break;
        }
        assert!(Instant::now() < end, "both observers must see Holder loss");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        observer.screen().unwrap().process,
        Process::HolderLost { last_pid: pid }
    );
    assert!(observer.screen().unwrap().holder_memory_lost);
    assert!(first.screen().unwrap().holder_memory_lost);
    assert_eq!(observer.screen().unwrap().retained_output, None);
    assert_eq!(
        first.screen().unwrap().process,
        observer.screen().unwrap().process
    );
    send(&mut other, "unrelated-survives");
    await_text(&mut other, "unrelated-survives");
    other.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

fn kill_holder(pid: u32) {
    #[cfg(unix)]
    let status = Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    #[cfg(windows)]
    let status = Command::new("taskkill.exe")
        .args(["/F", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

fn holder_pid(state: &Path, terminal: lyrel_wire::terminal::Terminal) -> u32 {
    use lyrel_transport::{Endpoint, PRIVATE};
    use lyrel_wire::holder::{Position, Request, Response};
    let catalog: serde_json::Value =
        serde_json::from_slice(&std::fs::read(state.join("terminal-catalog-v1.json")).unwrap())
            .unwrap();
    let entries = catalog["entries"].as_array().unwrap();
    let entry = entries
        .iter()
        .find(|entry| {
            serde_json::from_value::<lyrel_wire::terminal::Terminal>(entry["terminal"].clone()).ok()
                == Some(terminal)
        })
        .unwrap();
    let endpoint: Endpoint = serde_json::from_value(entry["endpoint"].clone()).unwrap();
    let mut holder = endpoint
        .connect(lyrel_wire::holder::VERSION, PRIVATE)
        .unwrap();
    holder
        .send(&Request::Read {
            from: Position::INITIAL,
        })
        .unwrap();
    let Response::Read { evidence, .. } = holder.recv().unwrap() else {
        panic!("expected Holder identity")
    };
    assert_eq!(evidence.terminal, terminal);
    evidence.holder_pid
}

#[cfg(unix)]
#[test]
#[ignore = "started as a foreground process by the terminal integration test"]
fn byte_fixture() {
    use std::io::{BufRead, Read, Write};
    let stty = Command::new("stty")
        .args(["raw", "-echo"])
        .status()
        .unwrap();
    assert!(stty.success());
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    for index in 0..28 {
        write!(
            output,
            "\r\nrow{index:02} has wrapping data with colored \x1b[31mletters\x1b[0m"
        )
        .unwrap();
    }
    let pid = std::process::id();
    write!(output, "\r\nstarted:{pid}\r\n").unwrap();
    output.flush().unwrap();
    let mut line = Vec::new();
    let mut replies = 0;
    let mut batch = 0;
    let wrapping_line = "wrap".repeat(16);
    while input.read_until(b'\n', &mut line).unwrap() > 0 {
        match line.as_slice() {
            b"split\n" => {
                output.write_all(b"\r\nCUT:\xe4").unwrap();
            }
            b"csi\n" => {
                output.write_all(b"\xb8\xad\x1b[38;2;12;").unwrap();
            }
            b"finish\n" => {
                output.write_all(b"34;56mSTYLE\x1b[0m\x1b[?25lEND").unwrap();
            }
            b"fill\n" => {
                for index in 0..45 {
                    writeln!(output, "\r{index:03} {wrapping_line} cells\r").unwrap();
                }
                batch += 1;
                write!(output, "\r\nfill-complete:{batch}\r\n").unwrap();
            }
            b"query-start\n" => {
                output.write_all(b"\r\nquery-pending:\x1b[").unwrap();
            }
            b"query\n" | b"query-end\n" => {
                if line == b"query\n" {
                    output.write_all(b"\x1b[").unwrap();
                }
                output.write_all(b"c").unwrap();
                output.flush().unwrap();
                let mut byte = [0];
                let mut response = Vec::new();
                while byte[0] != b'c' {
                    input.read_exact(&mut byte).unwrap();
                    response.push(byte[0]);
                    assert!(response.len() < 64);
                }
                assert!(response.starts_with(b"\x1b[?"), "{response:?}");
                replies += 1;
                write!(output, "\r\nanswer:{replies}\r\n").unwrap();
            }
            b"fresh\n" => {
                write!(output, "\r\nfresh:{pid}\r\n").unwrap();
            }
            b"blocked\n" => {
                output.write_all(b"\r\nblocked-input\r\n").unwrap();
                output.flush().unwrap();
                std::thread::sleep(Duration::from_millis(800));
                let mut accumulated = Vec::new();
                input.read_until(b'\n', &mut accumulated).unwrap();
                let written = accumulated.iter().take_while(|byte| **byte == b'Z').count();
                assert!(
                    written > 0 && written < 16 * 1024,
                    "not a partial native write: {written}"
                );
                assert_eq!(&accumulated[written..], b"FLOOD\n");
                for _ in 0..1024 {
                    output
                        .write_all(b"\r\nfixed row forcing old receipt eviction")
                        .unwrap();
                }
                output.write_all(b"\r\nflood-finished\r\n").unwrap();
            }
            b"signed\n" => {
                use lyrel_foundation::core::program_resume::{
                    PaneResumeToken, format_osc_7577_set,
                };
                let token =
                    PaneResumeToken::from_secret(std::env::var("LYREL_RESUME_TOKEN").unwrap());
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                write!(
                    output,
                    "{}",
                    format_osc_7577_set(
                        &token,
                        pid,
                        now,
                        None,
                        &["would-repeat-foreground".into()]
                    )
                )
                .unwrap();
            }
            _ => {
                write!(output, "\r\nmalformed fixture input\r\n").unwrap();
            }
        }
        output.flush().unwrap();
        line.clear();
    }
}

#[cfg(unix)]
fn raw_input(client: &mut Client, code: &[u8]) {
    assert!(matches!(
        client.request(ClientRequest::Input(code.to_vec())).unwrap(),
        ClientResponse::Written(lyrel_wire::terminal::WriteOutcome::Applied)
    ));
}

#[cfg(unix)]
#[test]
fn planned_then_crash_replay_matches_continuous_grid_and_answers_queries_once() {
    let state = fixture_state();
    let continuous_state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut continuous = Runtime::start(continuous_state.path());
    let mut actual = await_client(state.path());
    let mut expected = await_client(continuous_state.path());
    let fixture = vec![
        std::env::current_exe().unwrap().display().to_string(),
        "--exact".into(),
        "local_terminal::byte_fixture".into(),
        "--ignored".into(),
        "--nocapture".into(),
    ];
    let terminal = open(&mut actual, fixture.clone());
    let baseline = open(&mut expected, fixture);
    for (client, id) in [(&mut actual, terminal), (&mut expected, baseline)] {
        client.attach(id, SIZE).unwrap();
        client.request(ClientRequest::TakeControl).unwrap();
        await_text(client, "started:");
        raw_input(client, b"query\n");
        await_text(client, "answer:1");
        raw_input(client, b"split\n");
        await_text(client, "CUT:");
    }
    let before = actual.screen().unwrap().process.clone();
    actual.request(ClientRequest::Handover).unwrap();
    runtime.wait();
    let mut intermediate = Runtime::start(state.path());
    let mut actual = await_client(state.path());
    actual.attach(terminal, SIZE).unwrap();
    assert_eq!(actual.screen().unwrap().process, before);
    assert!(!actual.screen().unwrap().controlling);
    actual.request(ClientRequest::TakeControl).unwrap();
    for client in [&mut actual, &mut expected] {
        let interim = Size { cols: 39, rows: 15 };
        client.request(ClientRequest::Resize(interim)).unwrap();
        client
            .request(ClientRequest::Resize(Size { cols: 48, rows: 18 }))
            .unwrap();
        raw_input(client, b"csi\n");
        await_text(client, "CUT:中");
    }
    let before = actual.screen().unwrap().process.clone();
    intermediate.0.kill().unwrap();
    assert!(!intermediate.0.wait().unwrap().success());
    let mut next = Runtime::start(state.path());
    let mut actual = await_client(state.path());
    let size = Size { cols: 48, rows: 18 };
    actual.attach(terminal, size).unwrap();
    assert_eq!(actual.screen().unwrap().process, before);
    assert_eq!(actual.screen().unwrap().geometry_rev, 2);
    assert_eq!(
        actual.screen().unwrap().precision,
        lyrel_wire::terminal::Precision::Exact
    );
    actual.request(ClientRequest::TakeControl).unwrap();
    for client in [&mut actual, &mut expected] {
        raw_input(client, b"finish\n");
        await_text(client, "STYLEEND");
        raw_input(client, b"query\n");
        await_text(client, "answer:2");
        assert!(!client.text().contains("malformed fixture input"));
    }
    // The independently launched fixtures print different PIDs, which are
    // separately asserted above. Compare all remaining cell and style data.
    let filter = |client: &mut Client| {
        let screen = client.screen().unwrap().clone();
        let mut rows = client.rows().to_vec();
        let ClientResponse::History { rows: history, .. } = client
            .request(ClientRequest::History {
                before: screen.history.end,
                limit: 64,
            })
            .unwrap()
        else {
            panic!("missing history")
        };
        rows.extend(history);
        rows.retain(|row| {
            !lyrel_client::render(std::slice::from_ref(row), false).contains("started:")
        });
        (rows, screen.cursor, screen.modes, screen.history)
    };
    assert_eq!(filter(&mut actual), filter(&mut expected));
    raw_input(&mut actual, b"signed\n");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !actual.screen().unwrap().resume_verified {
        actual.update().unwrap();
        assert!(
            Instant::now() < deadline,
            "original process signature rejected after handover"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    actual.request(ClientRequest::Shutdown).unwrap();
    expected.request(ClientRequest::Shutdown).unwrap();
    next.wait();
    continuous.wait();
}

#[cfg(unix)]
#[test]
fn holder_receipts_survive_lost_ack_and_writer_transfer() {
    use lyrel_transport::{Endpoint, PRIVATE};
    use lyrel_wire::holder::VERSION;
    use lyrel_wire::holder::{Decision, Event, Position, Request, Response, TRANSFER_FILE, Writer};
    use lyrel_wire::terminal::{STATE_VERSION, WriteOutcome};
    use uuid::Uuid;

    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let fixture = vec![
        std::env::current_exe().unwrap().display().to_string(),
        "--exact".into(),
        "local_terminal::byte_fixture".into(),
        "--ignored".into(),
        "--nocapture".into(),
    ];
    let terminal = open(&mut client, fixture);
    client.attach(terminal, SIZE).unwrap();
    await_text(&mut client, "started:");
    runtime.0.kill().unwrap();
    runtime.0.wait().unwrap();

    let catalog: serde_json::Value = serde_json::from_slice(
        &std::fs::read(state.path().join("terminal-catalog-v1.json")).unwrap(),
    )
    .unwrap();
    let endpoint: Endpoint =
        serde_json::from_value(catalog["entries"][0]["endpoint"].clone()).unwrap();
    let owner: Uuid = serde_json::from_value(catalog["owner"].clone()).unwrap();
    let old = Writer { owner, epoch: 1 };
    let mut holder = endpoint.connect(VERSION, PRIVATE).unwrap();
    let rpc = |holder: &mut lyrel_transport::Wire, request| {
        holder.send(&request).unwrap();
        holder.recv::<Response>().unwrap()
    };
    let search = |holder: &mut lyrel_transport::Wire, needle: &[u8]| {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let Response::Read { events, .. } = rpc(
                holder,
                Request::Read {
                    from: Position::INITIAL,
                },
            ) else {
                panic!("expected Holder evidence")
            };
            let bytes: Vec<u8> = events
                .into_iter()
                .filter_map(|record| match record {
                    Event::Output { bytes, .. } => Some(bytes),
                    _ => None,
                })
                .flatten()
                .collect();
            if let Some(position) = bytes
                .windows(needle.len())
                .position(|probe| probe == needle)
            {
                break (position + needle.len()) as u64;
            }
            assert!(
                Instant::now() < deadline,
                "missing fixture bytes: {}",
                String::from_utf8_lossy(needle)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let target = Uuid::new_v4();
    assert!(matches!(
        rpc(
            &mut holder,
            Request::Prepare {
                writer: old,
                target
            }
        ),
        Response::Prepared
    ));
    assert!(
        matches!(rpc(&mut holder, Request::Claim { source: old.owner, target }), Response::Error { code, .. } if code == "Unprepared")
    );
    assert!(matches!(
        rpc(
            &mut holder,
            Request::Input {
                writer: old,
                bytes: b"query\n".to_vec()
            }
        ),
        Response::Written(WriteOutcome::Applied)
    ));
    let end = search(&mut holder, b"\x1b[c");
    let reply = |writer| Request::Reply {
        writer,
        generation: terminal.generation,
        end,
        bytes: b"\x1b[?62;c".to_vec(),
    };
    let mut dropped = endpoint.connect(VERSION, PRIVATE).unwrap();
    dropped.send(&reply(old)).unwrap();
    drop(dropped);
    search(&mut holder, b"answer:1");
    assert!(matches!(
        rpc(&mut holder, reply(old)),
        Response::Written(WriteOutcome::Applied)
    ));
    let decision = Decision {
        version: STATE_VERSION,
        source: old.owner,
        target,
        terminals: vec![terminal],
        exceptions: Vec::new(),
        history: Vec::new(),
    };
    let file = std::fs::File::create(state.path().join(TRANSFER_FILE)).unwrap();
    serde_json::to_writer(&file, &decision).unwrap();
    file.sync_all().unwrap();
    let Response::Claimed { writer: new, .. } = rpc(
        &mut holder,
        Request::Claim {
            source: old.owner,
            target,
        },
    ) else {
        panic!("durable claim failed")
    };
    assert_eq!(
        new,
        Writer {
            owner: target,
            epoch: 2
        }
    );
    assert!(
        matches!(rpc(&mut holder, Request::Claim { source: old.owner, target }), Response::Claimed { writer, .. } if writer == new)
    );
    for request in [
        Request::Input {
            writer: old,
            bytes: b"bad".to_vec(),
        },
        Request::Resize {
            writer: old,
            size: SIZE,
        },
        Request::Interrupt { writer: old },
        reply(old),
    ] {
        assert!(
            matches!(rpc(&mut holder, request), Response::Error { code, .. } if code == "StaleWriter")
        );
    }
    assert!(matches!(
        rpc(&mut holder, reply(new)),
        Response::Written(WriteOutcome::Applied)
    ));
    assert!(matches!(
        rpc(
            &mut holder,
            Request::Input {
                writer: new,
                bytes: b"query\n".to_vec()
            }
        ),
        Response::Written(WriteOutcome::Applied)
    ));
    let mut next = Runtime::start(state.path());
    let mut returning = await_client(state.path());
    returning.attach(terminal, SIZE).unwrap();
    await_text(&mut returning, "answer:2");
    assert!(!returning.text().contains("malformed fixture input"));
    #[cfg(target_os = "linux")]
    {
        let response = rpc(
            &mut holder,
            Request::Input {
                writer: new,
                bytes: b"blocked\n".to_vec(),
            },
        );
        assert!(matches!(response, Response::Written(WriteOutcome::Applied)));
        let blocked_end = search(&mut holder, b"blocked-input");
        let blocked = || Request::Reply {
            writer: new,
            generation: terminal.generation,
            end: blocked_end,
            bytes: vec![b'Z'; 16 * 1024],
        };
        assert!(matches!(
            rpc(&mut holder, blocked()),
            Response::Written(WriteOutcome::OutcomeUnknown)
        ));
        assert!(matches!(
            rpc(&mut holder, blocked()),
            Response::Written(WriteOutcome::OutcomeUnknown)
        ));
        std::thread::sleep(Duration::from_millis(850));
        assert!(matches!(
            rpc(
                &mut holder,
                Request::Input {
                    writer: new,
                    bytes: b"FLOOD\n".to_vec()
                }
            ),
            Response::Written(WriteOutcome::Applied)
        ));
        await_text(&mut returning, "flood-finished");
        let Response::Read { evidence, .. } = rpc(
            &mut holder,
            Request::Read {
                from: Position::INITIAL,
            },
        ) else {
            panic!("expected retained range")
        };
        assert!(evidence.first_kept.next_needed > blocked_end);
        assert!(matches!(
            rpc(
                &mut holder,
                Request::Seal {
                    writer: new,
                    through: evidence.head.next_needed
                }
            ),
            Response::Done
        ));
        assert!(matches!(
            rpc(&mut holder, blocked()),
            Response::Written(WriteOutcome::Sealed)
        ));
    }
    returning.request(ClientRequest::Shutdown).unwrap();
    next.wait();
}

#[cfg(windows)]
#[test]
fn bundled_conpty_drains_sustained_output_and_shuts_down() {
    let state = fixture_state();
    // The 2400-line flood is ~28 KB of terminal output, but the Holder charges
    // every drain read an event overhead on top of the bytes, and under load
    // ConPTY delivers the flood in many small reads. A retention near the raw
    // byte count (the suite default of 32 KB) then evicts unread output before
    // the Runtime's grid poller catches up; the resulting replay gap resets
    // the grid, and the rebuilt history covers only the small retained tail,
    // so `history.end` depends on poller timing. Keep the whole flood retained
    // so the drain is deterministic and the assertion below cannot race the
    // poller. Small-retention replay is exercised by the recovery tests.
    let mut runtime = Runtime::start_with_event_bytes(state.path(), 1024 * 1024);
    let mut client = await_client(state.path());
    let terminal = open(&mut client, ["pwsh.exe", "-NoLogo", "-NoProfile", "-Command", r#"for ($i=0; $i -lt 2400; $i++) { [Console]::WriteLine("drain-$i") }; [Console]::TreatControlCAsInput = $true; [Console]::WriteLine("drain-done"); $key = [Console]::ReadKey($true); if (([int] $key.KeyChar) -ne 3) { exit 19 }; [Console]::WriteLine("cancel-observed"); while ($null -ne [Console]::ReadLine()) {}"#].map(str::to_owned).to_vec());
    client.attach(terminal, SIZE).unwrap();
    await_text(&mut client, "drain-done");
    assert!(client.screen().unwrap().history.end > 500);
    client.request(ClientRequest::TakeControl).unwrap();
    let moment = Instant::now();
    client.request(ClientRequest::Interrupt).unwrap();
    await_text(&mut client, "cancel-observed");
    client.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
    assert!(moment.elapsed() < Duration::from_secs(4));
}

#[cfg(windows)]
#[test]
fn unavailable_bundled_conpty_reports_restore_instructions() {
    let state = fixture_state();
    let holder = std::path::Path::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
        .with_file_name("lyrel-holder.exe");
    let isolated_holder = state._sandbox.path().join("lyrel-holder.exe");
    std::fs::copy(holder, &isolated_holder).unwrap();
    let mut runtime = Runtime(
        Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state.path())
            .arg(isolated_holder)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut client = await_client(state.path());
    let error = client
        .request(ClientRequest::Open(Launch {
            argv: command(),
            cwd: None,
            size: SIZE,
        }))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("bundled Windows ConPTY unavailable"),
        "{error}"
    );
    assert!(error.contains("prepare-conpty.ps1"), "{error}");
    client.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

#[cfg(windows)]
#[test]
fn holder_inherits_host_job_without_breakaway_and_survives_runtime_replacement() {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::ptr::null;

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // SAFETY: null inputs create an unnamed, unshared job. Only this fixture's
    // child processes are assigned, and the handle cleans them up on failure.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    assert!(!raw.is_null(), "{}", std::io::Error::last_os_error());
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the job and correctly sized input are live through the call.
    assert_ne!(
        unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    let state = fixture_state();
    let start = || {
        let runtime = Runtime::start(state.path());
        // SAFETY: both handles are live and refer to fixture-owned objects. No
        // terminal can open before the fixture sends its authenticated request.
        assert_ne!(
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), runtime.0.as_raw_handle()) },
            0,
            "{}",
            std::io::Error::last_os_error()
        );
        runtime
    };
    let mut source = start();
    let mut client = await_client(state.path());
    let terminal = open(&mut client, command());
    client.attach(terminal, SIZE).unwrap();
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("foreground unavailable")
    };
    await_text(&mut client, &format!("original:{pid}"));
    let holder_id = holder_pid(state.path(), terminal);
    // SAFETY: the PID was returned by the authenticated, fixture-owned Holder.
    let holder = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, holder_id) };
    assert!(!holder.is_null(), "{}", std::io::Error::last_os_error());
    let holder = unsafe { OwnedHandle::from_raw_handle(holder) };
    let mut inherited_job = 0;
    // SAFETY: input handles and the output BOOL remain valid through the call.
    assert_ne!(
        unsafe {
            IsProcessInJob(
                holder.as_raw_handle(),
                job.as_raw_handle(),
                &mut inherited_job,
            )
        },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    assert_ne!(inherited_job, 0, "Holder did not inherit the host job");
    client.request(ClientRequest::Handover).unwrap();
    source.wait();

    let mut target = start();
    let mut returning = await_client(state.path());
    returning.attach(terminal, SIZE).unwrap();
    assert_eq!(
        returning.screen().unwrap().process,
        Process::Running { pid }
    );
    assert_eq!(holder_pid(state.path(), terminal), holder_id);
    returning.request(ClientRequest::TakeControl).unwrap();
    send(&mut returning, "restricted-host-job");
    await_text(&mut returning, &format!("reply:{pid}:restricted-host-job"));
    returning.request(ClientRequest::Shutdown).unwrap();
    target.wait();
}
