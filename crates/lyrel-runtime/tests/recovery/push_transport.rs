use super::{Runtime, SIZE, await_client, command, fixture_state, open};
use lyrel_client::{PushClient, PushNotice, TerminalClient, render};
use lyrel_transport::Endpoint;
use lyrel_wire::{
    file,
    push::{Change, Event},
    terminal::{ClientRequest, ClientResponse, Process, Size, WriteOutcome},
};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn await_screen(client: &mut PushClient, marker: &str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match client.next(Duration::from_millis(100)).unwrap() {
            Some(PushNotice::Display { .. }) => {
                client.acknowledge_display().unwrap();
                if client.text().contains(marker) {
                    return;
                }
            }
            Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
            None => {}
            Some(_) => panic!("unexpected operation receipt"),
        }
        assert!(
            Instant::now() < deadline,
            "missing {marker}: {:?}",
            client.text()
        );
    }
}

#[test]
fn v2_push_paints_the_original_process_alongside_v1() {
    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut legacy = await_client(state.path());
    let terminal = open(&mut legacy, command());
    legacy.attach(terminal, SIZE).unwrap();
    let legacy = TerminalClient::Legacy(legacy);
    let mut push = PushClient::connect(state.path()).unwrap();
    push.attach(terminal, SIZE, None).unwrap();
    await_screen(&mut push, "original:");
    let mut client = TerminalClient::Push(push);
    assert_eq!(
        legacy.screen().unwrap().process,
        client.screen().unwrap().process
    );
    assert_eq!(
        client.request(ClientRequest::TakeControl).unwrap(),
        ClientResponse::Done
    );
    client
        .request(ClientRequest::Input(b"pushed-echo\r".to_vec()))
        .unwrap();
    let TerminalClient::Push(push) = &mut client else {
        unreachable!();
    };
    await_screen(push, ":pushed-echo");
    assert!(render(client.rows(), false).contains(":pushed-echo"));
    let TerminalClient::Legacy(mut legacy) = legacy else {
        unreachable!();
    };
    legacy.update().unwrap();
    let mut legacy = TerminalClient::Legacy(legacy);
    assert!(render(legacy.rows(), false).contains(":pushed-echo"));
    legacy.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

fn next_notice(client: &mut PushClient) -> PushNotice {
    client
        .next(Duration::from_secs(8))
        .unwrap()
        .expect("terminal push")
}

fn next_frame(client: &mut PushClient) -> Option<u64> {
    loop {
        match next_notice(client) {
            PushNotice::Display { base_revision } => return base_revision,
            PushNotice::Event(event) => client.acknowledge_event(event.cursor).unwrap(),
            _ => panic!("unexpected operation receipt"),
        }
    }
}

fn next_event(client: &mut PushClient) -> Event {
    loop {
        match next_notice(client) {
            PushNotice::Event(event) => {
                client.acknowledge_event(event.cursor).unwrap();
                return event;
            }
            PushNotice::Display { .. } => client.acknowledge_display().unwrap(),
            _ => panic!("unexpected operation receipt"),
        }
    }
}

fn input(client: &mut PushClient, marker: &str) {
    let bytes = marker.bytes().chain(*b"\r").collect();
    assert_eq!(
        client.request(ClientRequest::Input(bytes)).unwrap(),
        ClientResponse::Written(WriteOutcome::Applied)
    );
}

#[test]
fn local_observer_coalesces_frames_while_reading_reliable_events() {
    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut legacy = await_client(state.path());
    let terminal = open(&mut legacy, command());
    let mut controller = PushClient::connect(state.path()).unwrap();
    let controller_info = controller.attach(terminal, SIZE, None).unwrap();
    await_screen(&mut controller, "original:");
    let mut observer = PushClient::connect(state.path()).unwrap();
    observer.attach(terminal, SIZE, None).unwrap();
    assert_eq!(next_frame(&mut observer), None);
    let initial_geometry_rev = observer.screen().unwrap().geometry_rev;
    controller.request(ClientRequest::TakeControl).unwrap();
    let event = next_notice(&mut observer);
    let PushNotice::Event(event) = event else {
        panic!("a display bypassed its credit")
    };
    assert_eq!(
        event.change,
        Change::Controller(Some(controller_info.client))
    );
    observer.acknowledge_event(event.cursor).unwrap();

    for marker in ["coalesced-a", "coalesced-b", "coalesced-c"] {
        input(&mut controller, marker);
        await_screen(&mut controller, &format!(":{marker}"));
        assert!(observer.next(Duration::from_millis(25)).unwrap().is_none());
    }
    observer.acknowledge_display().unwrap();
    // TakeControl incremented geometry_rev, so the coalesced frame resets the display baseline.
    assert_eq!(next_frame(&mut observer), None);
    assert!(observer.screen().unwrap().geometry_rev > initial_geometry_rev);
    assert!(observer.text().contains(":coalesced-c"));

    // Without another geometry_rev change, subsequent coalesced updates arrive as delta frames.
    let after_take = observer.screen().unwrap().rev;
    for marker in ["coalesced-d", "coalesced-e"] {
        input(&mut controller, marker);
        await_screen(&mut controller, &format!(":{marker}"));
        assert!(observer.next(Duration::from_millis(25)).unwrap().is_none());
    }
    observer.acknowledge_display().unwrap();
    assert_eq!(next_frame(&mut observer), Some(after_take));
    assert!(observer.text().contains(":coalesced-e"));

    let rev = observer.screen().unwrap().rev;
    observer.resynchronize_display().unwrap();
    assert_eq!(next_frame(&mut observer), None);
    assert!(observer.screen().unwrap().rev > rev);
    assert!(observer.text().contains(":coalesced-e"));
    observer.acknowledge_display().unwrap();

    let before = controller.screen().unwrap().geometry_rev;
    let size = Size { cols: 70, rows: 16 };
    controller.request(ClientRequest::Resize(size)).unwrap();
    assert_eq!(next_frame(&mut controller), None);
    assert_eq!(controller.screen().unwrap().size, size);
    assert!(controller.screen().unwrap().geometry_rev > before);
    legacy.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

fn exit_command() -> Vec<String> {
    #[cfg(unix)]
    return ["/bin/sh", "-c", "printf 'ready\\n'; while IFS= read -r line; do [ \"$line\" = exit-now ] && exit 17; printf 'reply:%s\\n' \"$line\"; done"].map(str::to_owned).to_vec();
    #[cfg(windows)]
    return ["pwsh.exe", "-NoLogo", "-NoProfile", "-Command", "[Console]::WriteLine('ready'); while ($null -ne ($line = [Console]::ReadLine())) { if ($line -eq 'exit-now') { exit 17 }; [Console]::WriteLine('reply:' + $line) }"].map(str::to_owned).to_vec();
}

#[test]
fn unread_subscription_disconnects_replays_then_reports_expired_cursor() {
    let state = fixture_state();
    let mut runtime = Runtime(
        Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state.path())
            .env("LYREL_RUNTIME_RELIABLE_BYTES", "512")
            .spawn()
            .unwrap(),
    );
    let mut legacy = await_client(state.path());
    let terminal = open(&mut legacy, exit_command());
    legacy.attach(terminal, SIZE).unwrap();
    let mut controller = PushClient::connect(state.path()).unwrap();
    let controller_info = controller.attach(terminal, SIZE, None).unwrap();
    await_screen(&mut controller, "ready");
    let pid = match &controller.screen().unwrap().process {
        Process::Running { pid } => *pid,
        other => panic!("{other:?}"),
    };
    let mut observer = PushClient::connect(state.path()).unwrap();
    let observer_info = observer.attach(terminal, SIZE, None).unwrap();
    assert_eq!(observer_info.reliable_bytes, 512);
    assert_eq!(next_frame(&mut observer), None);
    observer.acknowledge_display().unwrap();
    controller.request(ClientRequest::TakeControl).unwrap();
    let confirmed = next_event(&mut observer).cursor;
    assert_eq!(next_event(&mut controller).cursor, confirmed);

    for _ in 0..5 {
        legacy.request(ClientRequest::TakeControl).unwrap();
        assert!(
            matches!(next_event(&mut controller).change, Change::Controller(Some(id)) if id != controller_info.client)
        );
        controller.request(ClientRequest::TakeControl).unwrap();
        assert_eq!(
            next_event(&mut controller).change,
            Change::Controller(Some(controller_info.client))
        );
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match observer.next(Duration::from_millis(50)) {
            Err(error) => {
                let io = error
                    .downcast_ref::<std::io::Error>()
                    .expect("socket closed");
                assert!(matches!(
                    io.kind(),
                    std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
                ));
                break;
            }
            Ok(_) => assert!(
                Instant::now() < deadline,
                "over-limit subscription still live"
            ),
        }
    }

    let mut resumed = PushClient::connect(state.path()).unwrap();
    let info = resumed.attach(terminal, SIZE, Some(confirmed)).unwrap();
    assert!(info.gap.is_none());
    assert_eq!(info.cursor, confirmed);
    for offset in 1..=10 {
        let event = next_event(&mut resumed);
        assert_eq!(event.cursor.sequence, confirmed.sequence + offset);
        assert!(
            matches!(event.change, Change::Controller(Some(id)) if (id == controller_info.client) == (offset % 2 == 0))
        );
    }

    // Drop the writer with an unconfirmed save and reconcile its outcome by ID.
    let id = uuid::Uuid::new_v4();
    let path = state.path().join("reconcile.txt");
    let target = file::Target {
        host: file::Host::Runtime,
        path: path.to_str().unwrap().into(),
    };
    let bytes = b"survives a dropped subscription".to_vec();
    let mut writer = Endpoint::push_runtime(state.path())
        .unwrap()
        .connect_push()
        .unwrap();
    writer
        .send(
            lyrel_wire::push::CONTROL,
            &lyrel_wire::push::Command::Request(ClientRequest::File(file::Request::Save {
                id,
                target: target.clone(),
                baseline: file::Baseline::Missing,
                bytes: bytes.clone(),
            })),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::read(&path).ok().as_deref() != Some(bytes.as_slice()) {
        assert!(Instant::now() < deadline, "save never reached the target");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(writer);
    drop(resumed);
    for _ in 0..75 {
        legacy.request(ClientRequest::TakeControl).unwrap();
        next_event(&mut controller);
        controller.request(ClientRequest::TakeControl).unwrap();
        next_event(&mut controller);
    }

    let mut expired = PushClient::connect(state.path()).unwrap();
    let info = expired.attach(terminal, SIZE, Some(confirmed)).unwrap();
    let gap = info.gap.expect("expired cursor reports a gap");
    assert_eq!(gap.requested, confirmed);
    assert_eq!(gap.process, Process::Running { pid });
    assert_eq!(gap.controller, Some(controller_info.client));
    assert_eq!(
        expired
            .request(ClientRequest::File(file::Request::Reconcile { id, target }))
            .unwrap(),
        ClientResponse::File(file::Reply::Saved(file::Version::of(&bytes)))
    );
    input(&mut controller, "after-observer-stall");
    await_screen(&mut controller, "reply:after-observer-stall");
    input(&mut controller, "exit-now");
    assert_eq!(
        next_event(&mut controller).change,
        Change::Process(Process::Exited { pid, code: 17 })
    );
    legacy.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

#[test]
fn shipped_thin_client_paints_and_sends_input_through_v2() {
    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut admin = await_client(state.path());
    let terminal = open(&mut admin, command());
    let executable = std::path::Path::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
        .with_file_name(format!("lyrel-client{}", std::env::consts::EXE_SUFFIX));
    let mut client = Runtime(
        Command::new(executable)
            .arg(state.path())
            .arg("attach")
            .arg(serde_json::to_string(&terminal).unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = client.0.stdin.take().unwrap();
    let output = client.0.stdout.take().unwrap();
    let diagnostics = client.0.stderr.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    for stream in [
        Box::new(output) as Box<dyn std::io::Read + Send>,
        Box::new(diagnostics),
    ] {
        let send = send.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let wait = |marker: &str| {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let line = receive
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("missing {marker}: {error}"));
            if line.contains(marker) {
                break;
            }
        }
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    let (mut cursor, mut original) = (false, false);
    while !cursor || !original {
        let line = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        cursor |= line.starts_with("Event cursor");
        original |= line.contains("original:");
    }
    writeln!(input, "/take").unwrap();
    wait("Controller");
    writeln!(input, "cli-push").unwrap();
    wait(":cli-push");
    writeln!(input, "/quit").unwrap();
    client.wait();
    admin.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

fn delayed_endpoint(state: &std::path::Path) -> tempfile::TempDir {
    use std::io::Read;
    use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};

    let remote = Endpoint::push_runtime(state).unwrap();
    let local = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = Endpoint {
        address: local.local_addr().unwrap(),
        key: remote.key,
    };
    let proxy = tempfile::tempdir().unwrap();
    std::fs::write(
        proxy.path().join(lyrel_transport::PUSH_ENDPOINT),
        serde_json::to_vec(&endpoint).unwrap(),
    )
    .unwrap();
    std::thread::spawn(move || {
        let (client, _) = local.accept().unwrap();
        let server = TcpStream::connect(remote.address).unwrap();
        for (mut from, mut to) in [
            (client.try_clone().unwrap(), server.try_clone().unwrap()),
            (server, client),
        ] {
            to.set_nodelay(true).unwrap();
            std::thread::spawn(move || {
                let mut bytes = [0; 32 * 1024];
                while let Ok(count @ 1..) = from.read(&mut bytes) {
                    std::thread::sleep(Duration::from_millis(40));
                    if to.write_all(&bytes[..count]).is_err() {
                        break;
                    }
                }
                let _ = to.shutdown(Shutdown::Write);
            });
        }
    });
    proxy
}

#[test]
fn high_rtt_observer_gets_four_display_credits() {
    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut controller = await_client(state.path());
    let terminal = open(&mut controller, command());
    controller.attach(terminal, SIZE).unwrap();
    controller.request(ClientRequest::TakeControl).unwrap();
    super::await_text(&mut controller, "original:");
    let delayed = delayed_endpoint(state.path());
    let mut observer = PushClient::connect(delayed.path()).unwrap();
    observer.attach(terminal, SIZE, None).unwrap();
    assert_eq!(next_frame(&mut observer), None);
    // Let distinct foreground output reach the Runtime before each read.
    for ordinal in 1..=3 {
        let previous = observer.screen().unwrap().rev;
        let marker = format!("lagged-{ordinal}");
        super::send(&mut controller, &marker);
        super::await_text(&mut controller, &format!(":{marker}"));
        assert_eq!(next_frame(&mut observer), Some(previous));
    }
    super::send(&mut controller, "lagged-final");
    super::await_text(&mut controller, ":lagged-final");
    assert!(observer.next(Duration::from_millis(250)).unwrap().is_none());
    observer.acknowledge_display().unwrap();
    await_screen(&mut observer, ":lagged-final");
    controller.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

#[test]
fn packed_output_preserves_styles_utf8_graphemes_and_wide_continuations() {
    #[cfg(unix)]
    let argv = [
        "/bin/sh",
        "-c",
        "printf '\\033[31mA界é\\033[0m\\n'; read hold",
    ]
    .map(str::to_owned)
    .to_vec();
    #[cfg(windows)]
    let argv = ["pwsh.exe", "-NoLogo", "-NoProfile", "-Command", "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); [Console]::WriteLine(('{0}[31mA{1}e{2}{0}[0m' -f [char]27, [char]0x754c, [char]0x0301)); [Console]::ReadLine()"].map(str::to_owned).to_vec();
    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut legacy = await_client(state.path());
    let terminal = open(&mut legacy, argv);
    let mut client = PushClient::connect(state.path()).unwrap();
    client.attach(terminal, SIZE, None).unwrap();
    await_screen(&mut client, "A界é");
    let run = client
        .rows()
        .iter()
        .flat_map(|row| &row.runs)
        .find(|run| run.cells.iter().any(|cell| cell == "界"))
        .unwrap();
    assert_eq!(run.style.fg, lyrel_wire::terminal::Color::Named(1));
    assert!(
        run.cells
            .windows(4)
            .any(|cells| cells == ["A", "界", "", "é"])
    );
    legacy.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}
