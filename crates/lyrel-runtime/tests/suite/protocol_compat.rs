use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{Client, PushClient};
use lyrel_wire::push::VERSION;
use lyrel_wire::terminal::ClientRequest;
use lyrel_wire::workspace::{
    Axis, Block, CodeBlock, DiffBlock, DocumentBlock, MarkdownBlock, PluginBlock, ReceiptOutcome,
    UnknownBlock, WebviewBlock, WorkspaceLayout, WorkspaceMutation, WorkspaceOp,
};
use tempfile::TempDir;
use uuid::Uuid;

fn exe_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn runtime_bin_dir() -> PathBuf {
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
        crate::ensure_sibling_binaries();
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
            .env("LYREL_RUNTIME_EVENT_BYTES", "262144")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(id) = host_id {
            cmd.env("LYREL_RUNTIME_HOST_ID", id);
        }
        let child = cmd
            .spawn()
            .unwrap_or_else(|err| panic!("spawn {}: {err}", runtime_exe.display()));
        let deadline = Instant::now() + Duration::from_secs(12);
        while !state.join("runtime-endpoint.json").exists() {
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

    let mut code = CodeBlock::new(Some("crates/lyrel-runtime/src/lib.rs".into()));
    code.language = Some("rust".into());
    code.title = Some("Runtime".into());
    code.block_rev = 2;

    let mut markdown = MarkdownBlock::new(Some("README.md".into()));
    markdown.title = Some("Readme".into());
    markdown.content = Some("# Lyrel\n\nFlat multimodal persistence".into());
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
        serde_json::json!({ "refresh_ms": 1000, "tags": ["flat", "compat"] }),
    );

    // Deliberately non-canonical whitespace & key order to prove byte-exact preservation
    // for unknown future block kinds.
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
fn multimodal_and_plugin_blocks_persist_flat_and_preserve_op_id_idempotency() {
    let bin_dir = runtime_bin_dir();
    let state = FixtureState::new("lyrel-flat-blocks-");
    let runtime = RuntimeProc::start(&bin_dir, state.path(), Some("flat-local-compat"));

    let mut client = await_push_client(state.path());
    assert_eq!(client.protocol_version(), VERSION);

    let fixture = build_multimodal_workspace(&mut client);

    // Inspect the persisted workspace file on disk: known multimodal and Plugin blocks
    // serialize as flat first-class `type` variants, while unknown future blocks remain
    // wrapped in `type: "unknown"` with byte-exact `raw_payload`.
    let ws_file = state
        .path()
        .join(format!("workspace-{}.json", fixture.workspace_id));
    let deadline = Instant::now() + Duration::from_secs(10);
    let raw_json: serde_json::Value = loop {
        if let Ok(bytes) = std::fs::read(&ws_file)
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && value.to_string().contains(r#""kind":"ext.future_v5""#)
        {
            break value;
        }
        assert!(
            Instant::now() < deadline,
            "workspace {} did not persist its future block",
            fixture.workspace_id
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let serialized = raw_json.to_string();
    for expected_type in ["diff", "code", "markdown", "document", "webview", "plugin"] {
        assert!(
            serialized.contains(&format!(r#""type":"{expected_type}""#)),
            "persisted workspace missing flat variant {expected_type}: {serialized}"
        );
    }
    assert!(
        serialized.contains(r#""kind":"ext.future_v5""#),
        "persisted workspace missing forward-compat unknown block: {serialized}"
    );

    // Re-submitting every op_id MUST be idempotent (Applied, never OpIdReused).
    for (_, mutation) in &fixture.ops {
        let receipt = client.mutate_workspace(mutation.clone()).unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
    }

    drop(client);
    runtime.shutdown(state.path());

    // Restart runtime on the same state directory and verify lossless recovery + op_id receipts.
    let runtime2 = RuntimeProc::start(&bin_dir, state.path(), Some("flat-local-compat"));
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
