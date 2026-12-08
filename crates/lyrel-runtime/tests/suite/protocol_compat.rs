use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{Client, PushClient, PushNotice};
use lyrel_wire::push::{VERSION, VERSION_V3};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Launch, Process, Size, Terminal, WriteOutcome,
};
use lyrel_wire::workspace::{
    Axis, Block, CodeBlock, DiffBlock, DocumentBlock, MarkdownBlock, PluginBlock, ReceiptOutcome,
    UnknownBlock, WebviewBlock, WorkspaceLayout, WorkspaceMutation, WorkspaceOp,
};
use tempfile::TempDir;
use uuid::Uuid;

const SIZE: Size = Size { cols: 80, rows: 8 };

fn exe_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn m4_bin_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LYREL_M4_BIN_DIR") {
        return PathBuf::from(dir);
    }
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel-runtime"))
        .parent()
        .expect("runtime exe parent")
        .to_path_buf()
}

struct RuntimeProc {
    child: Child,
}

impl RuntimeProc {
    fn start(bin_dir: &Path, state: &Path, host_id: Option<&str>) -> Self {
        let runtime_exe = exe_path(bin_dir, "lyrel-runtime");
        let holder_exe = exe_path(bin_dir, "lyrel-holder");
        assert!(
            runtime_exe.exists(),
            "missing lyrel-runtime binary at {}",
            runtime_exe.display()
        );
        assert!(
            holder_exe.exists(),
            "missing lyrel-holder binary at {}",
            holder_exe.display()
        );
        let mut cmd = Command::new(&runtime_exe);
        cmd.arg(state)
            .arg(&holder_exe)
            .env("LYREL_NEXT_EVENT_BYTES", "262144")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(id) = host_id {
            cmd.env("LYREL_NEXT_HOST_ID", id);
        }
        if let Some(idle_ms) = std::env::var_os("LYREL_M3_M4_COLD_IDLE_MS") {
            cmd.env("LYREL_NEXT_COLD_TEST_IDLE_MS", idle_ms);
        }
        let child = cmd
            .spawn()
            .unwrap_or_else(|err| panic!("spawn {}: {err}", runtime_exe.display()));
        let deadline = Instant::now() + Duration::from_secs(12);
        while !state.join("terminal-runtime-v2.json").exists() {
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime ({}) did not publish push endpoint in time",
                runtime_exe.display()
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        Self { child }
    }

    fn wait_exit(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "lyrel-runtime exited with {status}");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not exit cleanly before deadline"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn shutdown(mut self, state: &Path) {
        if let Ok(mut client) = PushClient::connect(state) {
            let _ = client.request(ClientRequest::Shutdown);
        } else if let Ok(mut client) = Client::connect(state) {
            let _ = client.request(ClientRequest::Shutdown);
        }
        self.wait_exit();
    }
}

impl Drop for RuntimeProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct FixtureState {
    _sandbox: TempDir,
    root: PathBuf,
}

impl FixtureState {
    fn new(prefix: &str) -> Self {
        let sandbox = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
        let root = sandbox.path().join("next-state");
        Self {
            _sandbox: sandbox,
            root,
        }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

fn interactive_command() -> Vec<String> {
    #[cfg(unix)]
    return [
        "/bin/sh",
        "-c",
        r#"printf 'ready:%s\n' "$$"; while IFS= read -r line; do case "$line" in scrollback:*) tag="${line#scrollback:}"; i=0; while [ "$i" -lt 180 ]; do printf 'hist-%03d-%s-0123456789abcdefghijklmnopqrstuvwxyz\n' "$i" "$tag"; i=$((i+1)); done; printf 'scrollback-done:%s\n' "$tag" ;; *) printf 'reply:%s:%s\n' "$$" "$line" ;; esac; done"#,
    ]
    .map(str::to_owned)
    .to_vec();
    #[cfg(windows)]
    return [
        "pwsh.exe",
        "-NoLogo",
        "-NoProfile",
        "-Command",
        r#"[Console]::WriteLine("ready:$PID"); while ($null -ne ($line = [Console]::ReadLine())) { if ($line.StartsWith("scrollback:")) { $tag = $line.Substring(11); for ($i = 0; $i -lt 180; $i++) { [Console]::WriteLine(("hist-{0:D3}-{1}-0123456789abcdefghijklmnopqrstuvwxyz" -f $i, $tag)) }; [Console]::WriteLine("scrollback-done:$tag") } else { [Console]::WriteLine(("reply:{0}:{1}" -f $PID, $line)) } }"#,
    ]
    .map(str::to_owned)
    .to_vec();
}

fn newline_bytes(text: &str) -> Vec<u8> {
    #[cfg(windows)]
    return format!("{text}\r").into_bytes();
    #[cfg(unix)]
    return format!("{text}\n").into_bytes();
}

fn await_push_client(state: &Path) -> PushClient {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        match PushClient::connect(state) {
            Ok(client) => return client,
            Err(err) => {
                assert!(
                    Instant::now() < deadline,
                    "PushClient::connect failed: {err:#}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn wait_visible(client: &mut PushClient, expected: impl Fn(&PushClient) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !expected(client) {
        match client.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
            Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
            _ => {}
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for viewport text; current viewport:\n{}",
            client.text()
        );
    }
}

fn send_line(client: &mut PushClient, line: &str) {
    let reply = client
        .request(ClientRequest::Input(newline_bytes(line)))
        .unwrap();
    assert_eq!(reply, ClientResponse::Written(WriteOutcome::Applied));
}

fn open_interactive_terminal(state: &Path, disk_history: bool) -> (PushClient, Terminal, u32) {
    let mut client = await_push_client(state);
    let launch = Launch {
        argv: interactive_command(),
        cwd: None,
        size: SIZE,
    };
    let req = if disk_history {
        ClientRequest::OpenWithDiskHistory(launch)
    } else {
        ClientRequest::Open(launch)
    };
    let ClientResponse::Opened(terminal) = client.request(req).unwrap() else {
        panic!("expected ClientResponse::Opened");
    };
    client.attach(terminal, SIZE, None).unwrap();
    wait_visible(&mut client, |c| c.text().contains("ready:"));
    let Process::Running { pid } = client.screen().unwrap().process else {
        panic!("expected running foreground process");
    };
    client.request(ClientRequest::TakeControl).unwrap();
    (client, terminal, pid)
}

struct MultimodalWorkspaceFixture {
    workspace_id: Uuid,
    blocks: Vec<(Uuid, Block)>,
    ops: Vec<(Uuid, WorkspaceMutation)>,
    initial_layout: WorkspaceLayout,
}

fn build_multimodal_workspace(client: &mut PushClient) -> MultimodalWorkspaceFixture {
    let workspace_id = Uuid::new_v4();
    let id_diff = Uuid::new_v4();
    let id_code = Uuid::new_v4();
    let id_markdown = Uuid::new_v4();
    let id_document = Uuid::new_v4();
    let id_webview = Uuid::new_v4();
    let id_plugin = Uuid::new_v4();
    let id_future = Uuid::new_v4();

    let mut diff = DiffBlock::new("src/main.rs");
    diff.title = Some("Main Diff".into());
    diff.staged = true;
    diff.base_oid = Some("deadbeef12345678".into());
    diff.block_rev = 3;

    let mut code = CodeBlock::new("crates/lyrel-runtime/src/lib.rs");
    code.language = Some("rust".into());
    code.title = Some("Runtime".into());
    code.block_rev = 2;

    let mut markdown = MarkdownBlock::new(Some("README.md".into()));
    markdown.title = Some("Readme".into());
    markdown.content = Some("# Lyrel M4\n\nBidirectional compat".into());
    markdown.read_only = true;
    markdown.block_rev = 1;

    let mut document = DocumentBlock::new("docs/design.pdf");
    document.title = Some("Design PDF".into());
    document.mime = Some("application/pdf".into());
    document.block_rev = 4;

    let mut webview = WebviewBlock::new("https://example.invalid/preview");
    webview.title = Some("Preview".into());
    webview.block_rev = 5;

    let plugin = PluginBlock::new(
        "acme.metrics-panel",
        "metrics_card",
        "Metrics Panel",
        vec![serde_json::json!({
            "kind": "text",
            "id": "m1",
            "props": { "text": "CPU 12%" }
        })],
        serde_json::json!({ "refresh_ms": 1000, "tags": ["m4", "compat"] }),
    );

    // Deliberately non-canonical whitespace & key order to prove byte-exact preservation.
    let future_unknown = Block::Unknown(UnknownBlock {
        kind: "ext.future_v5".into(),
        raw_payload: r#"{  "z_field" : 99 , "a_field" : [ "keep" , "exact" ]  }"#.into(),
    });

    let blocks = vec![
        (id_diff, Block::Diff(diff)),
        (id_code, Block::Code(code)),
        (id_markdown, Block::Markdown(markdown)),
        (id_document, Block::Document(document)),
        (id_webview, Block::Webview(webview)),
        (id_plugin, Block::Plugin(plugin)),
        (id_future, future_unknown),
    ];

    let mut ops = Vec::new();
    let mut prev_id = None;
    for (idx, (block_id, block)) in blocks.iter().enumerate() {
        let op_id = Uuid::new_v4();
        let mutation = WorkspaceMutation {
            workspace_id,
            op_id,
            expected_layout_rev: idx as u64,
            operation: WorkspaceOp::SplitBlock {
                anchor: prev_id,
                new_block_id: *block_id,
                block: block.clone(),
                axis: if idx % 2 == 0 {
                    Axis::Horizontal
                } else {
                    Axis::Vertical
                },
                first: false,
            },
        };
        let receipt = client.mutate_workspace(mutation.clone()).unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
        assert_eq!(receipt.layout_rev, (idx + 1) as u64);
        ops.push((op_id, mutation));
        prev_id = Some(*block_id);
    }

    let initial_layout = client.workspace_snapshot(workspace_id).unwrap();
    MultimodalWorkspaceFixture {
        workspace_id,
        blocks,
        ops,
        initial_layout,
    }
}

fn assert_all_multimodal_blocks_match(
    layout: &WorkspaceLayout,
    fixture: &MultimodalWorkspaceFixture,
) {
    assert!(layout.root.is_some(), "workspace layout root missing");
    for (block_id, expected_typed) in &fixture.blocks {
        let actual = layout
            .blocks
            .get(block_id)
            .unwrap_or_else(|| panic!("missing block {block_id} in recovered workspace"));
        let initial = fixture
            .initial_layout
            .blocks
            .get(block_id)
            .unwrap_or_else(|| panic!("missing block {block_id} in initial snapshot"));
        // Exact equality with initial_layout proves both typed fields AND exact `raw_payload` bytes survived.
        assert_eq!(
            actual, initial,
            "block {block_id} raw/typed mismatch after recovery"
        );
        // Wire JSON equality with the freshly constructed typed block proves canonical encoding matches.
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected_typed).unwrap(),
            "block {block_id} wire representation mismatch"
        );
    }
}

#[test]
fn m4_multimodal_and_plugin_blocks_serialize_as_m3_unknown_envelope_and_preserve_op_id_idempotency()
{
    let bin_dir = m4_bin_dir();
    let state = FixtureState::new("lyrel-m4-envelope-");
    let runtime = RuntimeProc::start(&bin_dir, state.path(), Some("m4-local-compat"));

    let mut client = await_push_client(state.path());
    assert_eq!(client.protocol_version(), VERSION);

    let fixture = build_multimodal_workspace(&mut client);

    // Inspect the persisted workspace file on disk: every M4 multimodal and Plugin block
    // MUST be stored inside M3's `{ "type": "unknown", "kind": "...", "raw_payload": "..." }` envelope.
    let ws_file = state
        .path()
        .join(format!("workspace-{}.json", fixture.workspace_id));
    let raw_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ws_file).unwrap()).unwrap();
    let serialized = raw_json.to_string();
    for expected_kind in [
        "core.diff",
        "core.code",
        "core.markdown",
        "core.document",
        "core.webview",
        "plugin",
        "ext.future_v5",
    ] {
        assert!(
            serialized.contains(&format!(r#""kind":"{expected_kind}""#)),
            "persisted workspace missing unknown envelope for {expected_kind}: {serialized}"
        );
    }
    assert!(
        serialized.contains(r#""type":"unknown""#),
        "persisted workspace must use M3-compatible type:unknown envelope"
    );

    // Re-submitting every op_id MUST be idempotent (Applied, never OpIdReused).
    for (_, mutation) in &fixture.ops {
        let receipt = client.mutate_workspace(mutation.clone()).unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
    }

    drop(client);
    runtime.shutdown(state.path());

    // Restart M4 runtime on the same state directory and verify lossless recovery + op_id receipts.
    let runtime2 = RuntimeProc::start(&bin_dir, state.path(), Some("m4-local-compat"));
    let mut client2 = await_push_client(state.path());
    let snap = client2.workspace_snapshot(fixture.workspace_id).unwrap();
    assert_all_multimodal_blocks_match(&snap, &fixture);
    for (_, mutation) in &fixture.ops {
        let receipt = client2.mutate_workspace(mutation.clone()).unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
    }
    drop(client2);
    runtime2.shutdown(state.path());
}

#[test]
fn m4_runtime_coexists_with_v3_and_v4_clients_without_journal_sequence_errors() {
    let bin_dir = m4_bin_dir();
    let state = FixtureState::new("lyrel-v3-v4-coexist-");
    let runtime = RuntimeProc::start(&bin_dir, state.path(), Some("m4-coexist-host"));

    let (mut v4_client, terminal, pid) = open_interactive_terminal(state.path(), false);
    assert_eq!(v4_client.protocol_version(), VERSION);

    let mut v3_client = PushClient::connect_v3(state.path()).unwrap();
    assert_eq!(v3_client.protocol_version(), VERSION_V3);
    v3_client.attach(terminal, SIZE, None).unwrap();
    wait_visible(&mut v3_client, |c| {
        c.text().contains(&format!("ready:{pid}"))
    });

    // Mutate workspace layout via v4 (triggers WORKSPACE_EVENTS on v4 only, NOT v3 EVENTS).
    let ws_id = Uuid::new_v4();
    let block_id = Uuid::new_v4();
    let receipt = v4_client
        .mutate_workspace(WorkspaceMutation {
            workspace_id: ws_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_id,
                block: Block::Code(CodeBlock::new("src/coexist.rs")),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(receipt.outcome, ReceiptOutcome::Applied);

    // Send live terminal input on v4 and verify both v4 and v3 render it with no sequence error.
    send_line(&mut v4_client, "coexist-ping");
    let expected = format!("reply:{pid}:coexist-ping");
    wait_visible(&mut v4_client, |c| c.text().contains(&expected));
    wait_visible(&mut v3_client, |c| c.text().contains(&expected));

    drop(v3_client);
    drop(v4_client);
    runtime.shutdown(state.path());
}
