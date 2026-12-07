use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{Client, PushClient, PushNotice};
use lyrel_transport::{Endpoint, PRIVATE};
use lyrel_wire::holder::{
    ColdIndex, Request as HolderRequest, Response as HolderResponse, VERSION_V2,
};
use lyrel_wire::push::{HISTORY_BYTES, HistoryItem, HistoryRequest, VERSION, VERSION_V3};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Launch, Precision, Process, Size, Terminal, WriteOutcome,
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

fn m3_bin_dir() -> PathBuf {
    PathBuf::from(
        std::env::var_os("LYREL_M3_BIN_DIR")
            .expect("missing LYREL_M3_BIN_DIR pointing to compiled M3 (193aa420) binaries"),
    )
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

fn holder_cold_index(state: &Path, terminal: Terminal) -> Option<ColdIndex> {
    let bytes = std::fs::read(state.join("terminal-catalog-v1.json")).ok()?;
    let record: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let entry = record["entries"].as_array()?.iter().find(|entry| {
        serde_json::from_value::<Terminal>(entry["terminal"].clone())
            .ok()
            .is_some_and(|t| t == terminal)
    })?;
    let endpoint: Endpoint = serde_json::from_value(entry["holder_v2"].clone()).ok()?;
    let owner: Uuid = serde_json::from_value(record["owner"].clone()).ok()?;
    let mut wire = endpoint.connect(VERSION_V2, PRIVATE).ok()?;
    wire.send(&HolderRequest::Owner { owner }).ok()?;
    let HolderResponse::Claimed { writer, .. } = wire.recv().ok()? else {
        return None;
    };
    wire.send(&HolderRequest::ReadRecovery { writer }).ok()?;
    let HolderResponse::Recovery(material) = wire.recv().ok()? else {
        return None;
    };
    material.cold
}

fn wait_for_cold_pages(state: &Path, terminal: Terminal) -> ColdIndex {
    let deadline = Instant::now() + Duration::from_secs(75);
    loop {
        if let Some(cold) = holder_cold_index(state, terminal)
            && !cold.pages.is_empty()
        {
            let has_page_file = std::fs::read_dir(state)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .any(|e| e.path().extension().is_some_and(|ext| ext == "page"));
            if has_page_file {
                return cold;
            }
        }
        assert!(
            Instant::now() < deadline,
            "cold history page was not committed to disk within 75s"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn collect_all_history_text(client: &mut PushClient, terminal: Terminal) -> String {
    let mut before = None;
    let mut pages = Vec::new();
    loop {
        let page = client
            .history_page(HistoryRequest {
                terminal,
                before,
                rows: 64,
                bytes: HISTORY_BYTES,
            })
            .unwrap();
        pages.push(page.items);
        let Some(next) = page.next else { break };
        assert!(before.is_none_or(|prev| next < prev));
        before = Some(next);
        assert!(pages.len() < 128, "unexpectedly deep history pagination");
    }
    let mut out = String::new();
    for item in pages.into_iter().rev().flatten() {
        if let HistoryItem::Row(row) = item {
            for run in row.runs {
                for cell in run.cells {
                    out.push_str(&cell);
                }
            }
            out.push('\n');
        }
    }
    out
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

#[test]
#[ignore = "requires real M3 (193aa420) and M4 binaries via LYREL_M3_BIN_DIR and LYREL_M4_BIN_DIR"]
fn m4_client_connects_to_m3_runtime_with_v3_fallback_and_m3_client_connects_to_m4_runtime() {
    let m3 = m3_bin_dir();
    let m4 = m4_bin_dir();

    // Direction 1: M4 client -> M3 runtime (fallback to push::VERSION = 3).
    {
        let state = FixtureState::new("lyrel-m4-client-m3-rt-");
        let m3_rt = RuntimeProc::start(&m3, state.path(), Some("m3-host"));

        let (mut m4_client, terminal, pid) = open_interactive_terminal(state.path(), false);
        assert_eq!(
            m4_client.protocol_version(),
            VERSION_V3,
            "M4 PushClient must fall back cleanly to push::VERSION = 3 against M3 runtime"
        );
        assert!(m4_client.server_capabilities().is_empty());

        send_line(&mut m4_client, "m4-to-m3-ping");
        wait_visible(&mut m4_client, |c| {
            c.text().contains(&format!("reply:{pid}:m4-to-m3-ping"))
        });

        // Also verify real M4 `lyrel-client` binary `list` and `attach` work cleanly against M3 runtime.
        let m4_list_out = Command::new(exe_path(&m4, "lyrel-client"))
            .arg(state.path())
            .arg("list")
            .output()
            .unwrap();
        assert!(
            m4_list_out.status.success(),
            "M4 lyrel-client list failed against M3 runtime: stderr={}",
            String::from_utf8_lossy(&m4_list_out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&m4_list_out.stdout).contains(&terminal.id.to_string()),
            "M4 lyrel-client list output missing terminal ID: {}",
            String::from_utf8_lossy(&m4_list_out.stdout)
        );

        let mut m4_cli = Command::new(exe_path(&m4, "lyrel-client"))
            .arg(state.path())
            .arg("attach")
            .arg(serde_json::to_string(&terminal).unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        m4_cli
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"/quit\n")
            .unwrap();
        let out = m4_cli.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "M4 lyrel-client failed against M3 runtime: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(&format!("reply:{pid}:m4-to-m3-ping")),
            "M4 lyrel-client output missing terminal content: {}",
            String::from_utf8_lossy(&out.stdout)
        );

        drop(m4_client);
        m3_rt.shutdown(state.path());
    }

    // Direction 2: M3 client -> M4 runtime (v3 push path accepted cleanly with zero journal sequence errors).
    // Note: M3 `lyrel-client list` used the retired M1 `terminal-runtime-v1.json` endpoint (#631),
    // whereas M3 `lyrel-client attach` uses `PushClient` (push::VERSION = 3) over `terminal-runtime-v2.json`.
    {
        let state = FixtureState::new("lyrel-m3-client-m4-rt-");
        let m4_rt = RuntimeProc::start(&m4, state.path(), Some("m4-host"));

        let (mut m4_client, terminal, pid) = open_interactive_terminal(state.path(), false);
        assert_eq!(m4_client.protocol_version(), VERSION);

        // Trigger a workspace mutation on M4 so WORKSPACE_EVENTS is active alongside terminals.
        let ws_id = Uuid::new_v4();
        let first_block = Uuid::new_v4();
        let receipt = m4_client
            .mutate_workspace(WorkspaceMutation {
                workspace_id: ws_id,
                op_id: Uuid::new_v4(),
                expected_layout_rev: 0,
                operation: WorkspaceOp::SplitBlock {
                    anchor: None,
                    new_block_id: first_block,
                    block: Block::Diff(DiffBlock::new("src/compat.rs")),
                    axis: Axis::Horizontal,
                    first: false,
                },
            })
            .unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);

        // Verify real M3 `lyrel-client` binary `attach` connects via push v3 (`terminal-runtime-v2.json`),
        // takes control, sends input, receives output while WORKSPACE_EVENTS is active on M4,
        // and exits cleanly without disconnect or journal sequence errors.
        let mut m3_cli = Command::new(exe_path(&m3, "lyrel-client"))
            .arg(state.path())
            .arg("attach")
            .arg(serde_json::to_string(&terminal).unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let stdin = m3_cli.stdin.as_mut().unwrap();
            stdin.write_all(b"/take\n").unwrap();
            stdin.flush().unwrap();
            std::thread::sleep(Duration::from_millis(250));
            // Emit another M4 workspace event while the M3 v3 client is attached to confirm
            // M4 does not inject v4-only WORKSPACE_EVENTS frames into the M3 v3 session.
            let receipt2 = m4_client
                .mutate_workspace(WorkspaceMutation {
                    workspace_id: ws_id,
                    op_id: Uuid::new_v4(),
                    expected_layout_rev: 1,
                    operation: WorkspaceOp::SplitBlock {
                        anchor: Some(first_block),
                        new_block_id: Uuid::new_v4(),
                        block: Block::Code(CodeBlock::new("src/compat2.rs")),
                        axis: Axis::Vertical,
                        first: false,
                    },
                })
                .unwrap();
            assert_eq!(receipt2.outcome, ReceiptOutcome::Applied);
            stdin.write_all(b"m3-client-to-m4-rt\n").unwrap();
            stdin.flush().unwrap();
        }
        let expected_reply = format!("reply:{pid}:m3-client-to-m4-rt");
        wait_visible(&mut m4_client, |c| c.text().contains(&expected_reply));
        std::thread::sleep(Duration::from_millis(150));
        m3_cli
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"/quit\n")
            .unwrap();
        let attach_out = m3_cli.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&attach_out.stdout);
        let stderr = String::from_utf8_lossy(&attach_out.stderr);
        assert!(
            attach_out.status.success(),
            "M3 lyrel-client attach failed against M4 runtime: stderr={stderr}"
        );
        assert!(
            stdout.contains(&expected_reply),
            "M3 lyrel-client attach output missing terminal reply `{expected_reply}`: stdout={stdout}"
        );
        assert!(
            !stderr.contains("noncontinuous"),
            "M3 client hit journal sequence error: {stderr}"
        );

        drop(m4_client);
        m4_rt.shutdown(state.path());
    }
}

#[test]
#[ignore = "requires real M3 (193aa420) and M4 binaries via LYREL_M3_BIN_DIR and LYREL_M4_BIN_DIR"]
fn m4_multimodal_and_plugin_workspace_round_trips_through_m3_runtime_losslessly_with_op_id() {
    let m3 = m3_bin_dir();
    let m4 = m4_bin_dir();
    let state = FixtureState::new("lyrel-m4-m3-m4-ws-");

    // 1. M4 runtime creates workspace with all 5 multimodal blocks + Plugin block + future UnknownBlock.
    let fixture = {
        let m4_rt = RuntimeProc::start(&m4, state.path(), Some("compat-ws-host"));
        let mut client = await_push_client(state.path());
        assert_eq!(client.protocol_version(), VERSION);
        let fixture = build_multimodal_workspace(&mut client);
        drop(client);
        m4_rt.shutdown(state.path());
        fixture
    };

    // 2. M3 (193aa420) runtime reads M4's persisted workspace without parse errors,
    //    preserves all blocks verbatim as UnknownBlock, rewrites the workspace with a new mutation,
    //    and preserves op_id idempotency receipts.
    let m3_added_block_id = Uuid::new_v4();
    let m3_added_terminal = Terminal {
        id: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };
    {
        let m3_rt = RuntimeProc::start(&m3, state.path(), Some("compat-ws-host"));
        let mut client = await_push_client(state.path());
        assert_eq!(client.protocol_version(), VERSION_V3);

        let snap_from_m3 = client.workspace_snapshot(fixture.workspace_id).unwrap();
        assert_eq!(snap_from_m3.layout_rev, fixture.blocks.len() as u64);
        assert_all_multimodal_blocks_match(&snap_from_m3, &fixture);

        // Re-submitting an M4 op_id directly against M3 must succeed idempotently (no OpIdReused).
        for (_, mutation) in &fixture.ops {
            let receipt = client.mutate_workspace(mutation.clone()).unwrap();
            assert_eq!(
                receipt.outcome,
                ReceiptOutcome::Applied,
                "M3 runtime must honor M4 op_id receipt idempotently"
            );
        }

        // Perform a new mutation ON M3 so M3 actually serializes and writes the workspace back to disk.
        let target_block_id = fixture.blocks.last().unwrap().0;
        let m3_receipt = client
            .mutate_workspace(WorkspaceMutation {
                workspace_id: fixture.workspace_id,
                op_id: Uuid::new_v4(),
                expected_layout_rev: fixture.blocks.len() as u64,
                operation: WorkspaceOp::SplitBlock {
                    anchor: Some(target_block_id),
                    new_block_id: m3_added_block_id,
                    block: Block::Terminal {
                        terminal: m3_added_terminal,
                    },
                    axis: Axis::Horizontal,
                    first: false,
                },
            })
            .unwrap();
        assert_eq!(m3_receipt.outcome, ReceiptOutcome::Applied);

        drop(client);
        m3_rt.shutdown(state.path());
    }

    // 3. M4 runtime restarts on the M3-rewritten state directory and recovers every block
    //    losslessly with all original op_id receipts intact.
    {
        let m4_rt = RuntimeProc::start(&m4, state.path(), Some("compat-ws-host"));
        let mut client = await_push_client(state.path());
        assert_eq!(client.protocol_version(), VERSION);

        let recovered = client.workspace_snapshot(fixture.workspace_id).unwrap();
        assert_eq!(recovered.layout_rev, (fixture.blocks.len() + 1) as u64);
        assert_all_multimodal_blocks_match(&recovered, &fixture);
        assert_eq!(
            recovered.blocks.get(&m3_added_block_id),
            Some(&Block::Terminal {
                terminal: m3_added_terminal,
            })
        );

        // Re-submitting every original M4 op_id after the M4 -> M3 -> M4 round-trip MUST
        // still succeed idempotently without OpIdReused.
        for (_, mutation) in &fixture.ops {
            let receipt = client.mutate_workspace(mutation.clone()).unwrap();
            assert_eq!(
                receipt.outcome,
                ReceiptOutcome::Applied,
                "M4 must preserve op_id idempotency after M3 round-trip"
            );
        }

        drop(client);
        m4_rt.shutdown(state.path());
    }
}

fn verify_planned_handover_with_cold_history(
    source_dir: &Path,
    target_dir: &Path,
    expected_source_version: u16,
    expected_target_version: u16,
    marker_tag: &str,
) {
    let state = FixtureState::new(&format!("lyrel-handover-{marker_tag}-"));
    let mut source_rt = RuntimeProc::start(source_dir, state.path(), Some("handover-host"));

    let (mut client, terminal, pid) = open_interactive_terminal(state.path(), true);
    assert_eq!(client.protocol_version(), expected_source_version);

    // Produce enough scrollback to form a cold history page with a unique searchable marker.
    send_line(&mut client, &format!("scrollback:{marker_tag}"));
    wait_visible(&mut client, |c| {
        c.text().contains(&format!("scrollback-done:{marker_tag}"))
    });

    let cold = wait_for_cold_pages(state.path(), terminal);
    assert!(
        !cold.pages.is_empty(),
        "expected at least one cold page committed before handover"
    );

    let needle = format!("hist-005-{marker_tag}");
    let pre_hit = client
        .find_history(terminal, &needle)
        .unwrap()
        .expect("cold history marker must be searchable before handover");
    assert_eq!(client.history_selection_text(pre_hit).unwrap(), needle);
    drop(client);

    // Planned handover on source runtime.
    let mut coordinator = await_push_client(state.path());
    let decision = coordinator.request(ClientRequest::Handover).unwrap();
    assert!(
        matches!(decision, ClientResponse::Transferred { .. }),
        "expected Transferred handover decision, got {decision:?}"
    );
    drop(coordinator);
    source_rt.wait_exit();

    // Start target runtime on the same state directory (claiming the live Holder).
    let target_rt = RuntimeProc::start(target_dir, state.path(), Some("handover-host"));
    let mut recovered = await_push_client(state.path());
    assert_eq!(recovered.protocol_version(), expected_target_version);

    recovered.attach(terminal, SIZE, None).unwrap();
    wait_visible(&mut recovered, |c| c.screen().is_some());

    let screen = recovered.screen().unwrap();
    assert_eq!(
        screen.process,
        Process::Running { pid },
        "live foreground process must survive planned handover"
    );
    assert_eq!(
        screen.precision,
        Precision::Exact,
        "planned handover must recover Exact screen precision"
    );
    assert!(!screen.controlling);

    // Verify cold history survived handover and is searchable and readable.
    let post_hit = recovered
        .find_history(terminal, &needle)
        .unwrap()
        .expect("cold history marker must be searchable after handover");
    assert_eq!(recovered.history_selection_text(post_hit).unwrap(), needle);

    let full_history = collect_all_history_text(&mut recovered, terminal);
    assert!(
        full_history.contains(&needle),
        "paginated cold history after handover must contain {needle}"
    );

    // Verify live terminal I/O continues on the exact same foreground process.
    recovered.request(ClientRequest::TakeControl).unwrap();
    let follow_up = format!("alive-after-{marker_tag}");
    send_line(&mut recovered, &follow_up);
    wait_visible(&mut recovered, |c| {
        c.text().contains(&format!("reply:{pid}:{follow_up}"))
    });

    drop(recovered);
    target_rt.shutdown(state.path());
}

#[test]
#[ignore = "requires real M3 (193aa420) and M4 binaries via LYREL_M3_BIN_DIR and LYREL_M4_BIN_DIR"]
fn m3_to_m4_planned_handover_preserves_live_holder_exact_precision_and_cold_history() {
    verify_planned_handover_with_cold_history(
        &m3_bin_dir(),
        &m4_bin_dir(),
        VERSION_V3,
        VERSION,
        "m3-to-m4",
    );
}

#[test]
#[ignore = "requires real M3 (193aa420) and M4 binaries via LYREL_M3_BIN_DIR and LYREL_M4_BIN_DIR"]
fn m4_to_m3_planned_handover_preserves_live_holder_exact_precision_and_cold_history() {
    verify_planned_handover_with_cold_history(
        &m4_bin_dir(),
        &m3_bin_dir(),
        VERSION,
        VERSION_V3,
        "m4-to-m3",
    );
}
