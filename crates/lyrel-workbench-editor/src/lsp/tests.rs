#![allow(clippy::field_reassign_with_default)]

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};
use lsp_types::{
    AnnotatedTextEdit, CodeAction, CodeActionOrCommand, CodeActionProviderCapability,
    DocumentChangeOperation, DocumentChanges, OneOf, OptionalVersionedTextDocumentIdentifier,
    Position, Range, ResourceOp, ServerCapabilities, TextDocumentEdit, TextEdit, WorkspaceEdit,
};
use lyrel_foundation::core::lsp::{LspActivationMode, LspLanguageConfig};
use lyrel_host::{
    Host as _, HostId, SharedHost, StdioProcessControl, StdioProcessEvent, StdioProcessHandle,
    StdioProcessSpec,
};

use super::*;
use crate::code_editor::test_host::{FileHost, canonical_tempdir};
use crate::lsp::rpc::FrameReader;

/// A `file://` URI spelled out, not built from a path: these tests are
/// about grouping URIs, and `/a.rs` is not an absolute path on Windows.
fn uri(path: &str) -> Uri {
    format!("file://{path}").parse().unwrap()
}

fn edit(line: u32, text: &str) -> TextEdit {
    TextEdit {
        range: Range::new(Position::new(line, 0), Position::new(line, 1)),
        new_text: text.into(),
    }
}

#[test]
fn unix_file_uris_round_trip_cross_platform() {
    let path = Path::new("/tmp/a dir/ü.rs");
    let u = path_to_uri_for_host(path, '/').unwrap();
    assert_eq!(u.as_str(), "file:///tmp/a%20dir/%C3%BC.rs");
    assert_eq!(uri_to_path_for_host(&u, '/').as_deref(), Some(path));
    let web: Uri = "https://docs.rs/x".parse().unwrap();
    assert_eq!(uri_to_path_for_host(&web, '/'), None);
}

#[test]
fn a_workspace_edit_is_grouped_by_file_from_either_shape() {
    let files = workspace_edit_files(WorkspaceEdit {
        changes: Some(HashMap::from([
            (uri("/b.rs"), vec![edit(1, "b")]),
            (uri("/a.rs"), vec![edit(0, "a")]),
        ])),
        ..Default::default()
    });
    let names: Vec<&str> = files.iter().map(|(u, _)| u.as_str()).collect();
    assert_eq!(names, ["file:///a.rs", "file:///b.rs"]);

    let doc_edit = |path: &str, edits: Vec<OneOf<TextEdit, AnnotatedTextEdit>>| TextDocumentEdit {
        text_document: OptionalVersionedTextDocumentIdentifier {
            uri: uri(path),
            version: None,
        },
        edits,
    };
    let files = workspace_edit_files(WorkspaceEdit {
        document_changes: Some(DocumentChanges::Operations(vec![
            DocumentChangeOperation::Edit(doc_edit("/a.rs", vec![OneOf::Left(edit(0, "x"))])),
            DocumentChangeOperation::Op(ResourceOp::Create(lsp_types::CreateFile {
                uri: uri("/new.rs"),
                options: None,
                annotation_id: None,
            })),
            DocumentChangeOperation::Edit(doc_edit(
                "/a.rs",
                vec![OneOf::Right(AnnotatedTextEdit {
                    text_edit: edit(2, "y"),
                    annotation_id: "rename".into(),
                })],
            )),
        ])),
        ..Default::default()
    });
    assert_eq!(
        files.len(),
        1,
        "edits to one file are merged; resource ops skipped"
    );
    let texts: Vec<&str> = files[0].1.iter().map(|e| e.new_text.as_str()).collect();
    assert_eq!(texts, ["x", "y"]);
}

#[test]
fn a_rename_across_a_file_applies_every_occurrence() {
    let text = "fn foo() {}\nfn main() { foo(); /* 🎉 */ foo(); }\n";
    let at = |line, start, end| TextEdit {
        range: Range::new(Position::new(line, start), Position::new(line, end)),
        new_text: "renamed".into(),
    };
    let edits = vec![at(1, 12, 15), at(0, 3, 6), at(1, 28, 31)];
    assert_eq!(
        convert::apply_edits(text, &edits, Encoding::Utf16),
        "fn renamed() {}\nfn main() { renamed(); /* 🎉 */ renamed(); }\n"
    );
}

// ---- In-memory FakeServer over StdioProcessHandle ----

struct InMemoryControl {
    stdin_tx: smol::channel::Sender<Vec<u8>>,
    stdout_tx: smol::channel::Sender<StdioProcessEvent>,
    killed: Arc<AtomicBool>,
}

impl StdioProcessControl for InMemoryControl {
    fn write_stdin(&self, bytes: &[u8]) -> io::Result<()> {
        self.stdin_tx
            .send_blocking(bytes.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "fake server closed"))
    }

    fn close_stdin(&self) -> io::Result<()> {
        self.stdin_tx.close();
        Ok(())
    }

    fn kill(&self) -> io::Result<()> {
        self.killed.store(true, Ordering::SeqCst);
        let _ = self
            .stdout_tx
            .try_send(StdioProcessEvent::Exited { code: Some(1) });
        self.stdout_tx.close();
        self.stdin_tx.close();
        Ok(())
    }

    fn kill_async(&self) {
        let _ = self.kill();
    }

    fn on_consumed(&self, _bytes: usize) {}

    fn pid(&self) -> Option<u32> {
        Some(4242)
    }
}

/// In-memory LSP server attached to a `StdioProcessHandle` — no OS child
/// process or external binary needed.
struct InMemoryFakeServer {
    frames: FrameReader,
    stdin_rx: smol::channel::Receiver<Vec<u8>>,
    stdout_tx: smol::channel::Sender<StdioProcessEvent>,
    killed: Arc<AtomicBool>,
}

impl InMemoryFakeServer {
    fn pair() -> (StdioProcessHandle, Self) {
        let (stdin_tx, stdin_rx) = smol::channel::unbounded();
        let (stdout_tx, stdout_rx) = smol::channel::unbounded();
        let killed = Arc::new(AtomicBool::new(false));
        let control = Arc::new(InMemoryControl {
            stdin_tx,
            stdout_tx: stdout_tx.clone(),
            killed: killed.clone(),
        });
        let handle = StdioProcessHandle::new(stdout_rx, control);
        let server = Self {
            frames: FrameReader::default(),
            stdin_rx,
            stdout_tx,
            killed,
        };
        (handle, server)
    }

    /// Wait for the next JSON-RPC frame while pumping GPUI's test executor.
    ///
    /// Blocking directly on `stdin_rx.recv_blocking()` without pumping `cx` can
    /// deadlock when the client sends the request from a `cx.spawn` continuation
    /// (e.g. `finish_spawn` sending `initialize` right after `spawn_stdio`
    /// completes on an `off_thread` worker).
    fn next(&mut self, cx: &mut TestAppContext) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if let Some(msg) = self.try_next() {
                return msg;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for next LSP message from client"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn try_next(&mut self) -> Option<Value> {
        loop {
            if let Some(body) = self.frames.next_frame() {
                return Some(serde_json::from_slice(&body).unwrap());
            }
            match self.stdin_rx.try_recv() {
                Ok(chunk) => self.frames.push(&chunk),
                Err(_) => return None,
            }
        }
    }

    fn send(&self, value: Value) {
        let bytes = rpc::encode(&value);
        let _ = self
            .stdout_tx
            .send_blocking(StdioProcessEvent::Stdout(bytes));
    }

    fn respond_ok(&self, id: Value, result: Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }));
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }));
    }

    fn crash(&self) {
        let _ = self
            .stdout_tx
            .send_blocking(StdioProcessEvent::Exited { code: Some(1) });
        self.stdout_tx.close();
        self.stdin_rx.close();
    }

    fn was_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    /// Answer the `initialize` request with `caps`, pumping `cx` until the
    /// client's `finish_spawn` task actually writes `initialize`.
    fn handshake(&mut self, cx: &mut TestAppContext, caps: ServerCapabilities) -> Value {
        let init = self.next(cx);
        assert_eq!(init["method"], "initialize");
        self.respond_ok(init["id"].clone(), json!({ "capabilities": caps }));
        init
    }
}

fn install_spawner(host: &FileHost) -> Arc<Mutex<Vec<(StdioProcessSpec, InMemoryFakeServer)>>> {
    let spawned: Arc<Mutex<Vec<(StdioProcessSpec, InMemoryFakeServer)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let spawned_clone = spawned.clone();
    host.set_stdio_spawner(Arc::new(move |spec| {
        let (handle, server) = InMemoryFakeServer::pair();
        spawned_clone.lock().unwrap().push((spec, server));
        Ok(handle)
    }));
    spawned
}

fn pump_until(cx: &mut TestAppContext, mut cond: impl FnMut(&mut TestAppContext) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if cond(cx) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for LSP test condition"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct EmptyView;
impl gpui_kit::Render for EmptyView {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        _cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
    }
}

fn make_buffer(
    cx: &mut TestAppContext,
    host: SharedHost,
    path: PathBuf,
    language: &'static str,
    text: &str,
) -> (
    gpui_kit::WindowHandle<EmptyView>,
    Entity<EditorState>,
    Entity<popups::EditorPopups>,
    LspBuffer,
) {
    cx.executor().allow_parking();
    let text = text.to_owned();
    let window = cx.add_window(|_, _| EmptyView);
    let (input, popups) = window
        .update(cx, |_, window, cx| {
            let input = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language(language)
                    .default_value(text)
            });
            let popups = cx.new(|cx| popups::EditorPopups::new(&input, window, cx));
            (input, popups)
        })
        .unwrap();
    let buf = LspBuffer {
        id: BufferId::new(),
        host,
        input: input.clone(),
        popups: popups.clone(),
        path,
        language: language.into(),
        app: WeakEntity::new_invalid(),
    };
    (window, input, popups, buf)
}

// ---- End-to-End Tests (#460) ----

#[gpui_kit::test]
fn local_and_remote_workspaces_run_lsp_over_shared_host_and_unsupported_degrades_gracefully(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.lsp_remote_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    // 1. Local workspace via FileHost(HostId::LOCAL)
    let local_dir = canonical_tempdir();
    let local_root = local_dir.path().join("proj");
    std::fs::create_dir_all(local_root.join("src")).unwrap();
    std::fs::write(local_root.join("Cargo.toml"), "[package]\nname = \"a\"\n").unwrap();
    let local_file = local_root.join("src").join("lib.rs");
    std::fs::write(&local_file, "fn main() {}\n").unwrap();

    let local_host = FileHost::new(HostId::LOCAL);
    local_host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let local_spawned = install_spawner(&local_host);

    // 2. Remote workspace via FileHost::mapped(HostId(42), ...) with Unix paths
    let remote_backing = canonical_tempdir();
    std::fs::create_dir_all(remote_backing.path().join("repo/src")).unwrap();
    std::fs::write(
        remote_backing.path().join("repo/Cargo.toml"),
        "[package]\nname = \"r\"\n",
    )
    .unwrap();
    std::fs::write(
        remote_backing.path().join("repo/src/lib.rs"),
        "fn remote() {}\n",
    )
    .unwrap();
    let remote_host = FileHost::mapped(HostId(42), remote_backing.path());
    remote_host.register_executable("rust-analyzer", "/remote/bin/rust-analyzer");
    let remote_spawned = install_spawner(&remote_host);
    let remote_file = PathBuf::from("/repo/src/lib.rs");

    // 3. Unsupported remote peer (lacks lsp-process-v1)
    let old_host = FileHost::mapped(HostId(99), remote_backing.path());
    old_host.set_lsp_supported(false);
    let old_file = PathBuf::from("/repo/src/lib.rs");

    let (_w1, _i1, _p1, local_buf) = make_buffer(
        cx,
        local_host.clone(),
        local_file.clone(),
        "rust",
        "fn main() {}\n",
    );
    let (_w2, _i2, _p2, remote_buf) = make_buffer(
        cx,
        remote_host.clone(),
        remote_file.clone(),
        "rust",
        "fn remote() {}\n",
    );
    let (_w3, _i3, _p3, old_buf) = make_buffer(
        cx,
        old_host.clone(),
        old_file.clone(),
        "rust",
        "fn remote() {}\n",
    );

    let app_id = EntityId::from(100u64);
    cx.update(|cx| {
        LspStore::sync_window(app_id, vec![local_buf, remote_buf, old_buf], cx);
    });

    // Wait for both local and remote servers to spawn.
    pump_until(cx, |_| {
        local_spawned.lock().unwrap().len() == 1 && remote_spawned.lock().unwrap().len() == 1
    });
    assert_eq!(old_host.stdio_spawns.load(Ordering::SeqCst), 0);

    // Complete handshake on both servers.
    let (local_spec, mut local_srv) = local_spawned.lock().unwrap().remove(0);
    assert_eq!(local_spec.cwd.as_deref(), Some(local_root.as_path()));
    local_srv.handshake(cx, ServerCapabilities::default());

    let (remote_spec, mut remote_srv) = remote_spawned.lock().unwrap().remove(0);
    assert_eq!(remote_spec.cwd.as_deref(), Some(Path::new("/repo")));
    remote_srv.handshake(cx, ServerCapabilities::default());

    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &local_file, "rust", cx),
                Some(LspStatus::Running { .. })
            ) && matches!(
                LspStore::status(HostId(42), &remote_file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Unsupported peer degrades cleanly without crashing.
    cx.update(|cx| {
        assert_eq!(
            LspStore::status(HostId(99), &old_file, "rust", cx),
            Some(LspStatus::Unsupported)
        );
        let snap = LspStore::workspace_snapshot(HostId(99), &old_file, "rust", cx).unwrap();
        assert!(!snap.host_supported);
        assert_eq!(snap.capsule_label(), "LSP: Unsupported");
    });

    // Remote server publishes a diagnostic over the SharedHost stdio channel.
    remote_srv.notify(
        "textDocument/publishDiagnostics",
        json!({
            "uri": "file:///repo/src/lib.rs",
            "diagnostics": [{
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 2 } },
                "severity": 1,
                "message": "remote type error"
            }]
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId(42), &remote_file, "rust", cx)
                .is_some_and(|s| s.errors == 1)
        })
    });
}

#[gpui_kit::test]
fn on_demand_starts_zero_servers_until_enabled_and_persists_opt_in(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let _lock = lyrel_ui_base::config::Config::lock_config_file();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::OnDemand);
        cfg.lsp_local_mode = LspActivationMode::OnDemand;
        cfg.save();
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"od\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (_w, _i, _p, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", "fn main() {}\n");
    cx.update(|cx| LspStore::sync_window(EntityId::from(101u64), vec![buf], cx));

    // Wait for discovery to finish.
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file, "rust", cx)
                .is_some_and(|s| s.workspace_root == root)
        })
    });
    // Zero LSP processes spawned in on_demand mode!
    assert_eq!(host.stdio_spawns.load(Ordering::SeqCst), 0);
    cx.update(|cx| {
        let snap = LspStore::workspace_snapshot(HostId::LOCAL, &file, "rust", cx).unwrap();
        assert!(!snap.active);
        assert_eq!(snap.capsule_label(), "LSP: Off (Click to start)");
    });

    // Enable LSP for this workspace -> persists opt-in & spawns server.
    cx.update(|cx| {
        LspStore::set_workspace_enabled(HostId::LOCAL, "local", &root, true, cx);
    });
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(cx, ServerCapabilities::default());
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Verify persistence across sessions via Config::load().
    let reloaded = lyrel_ui_base::config::Config::load();
    assert_eq!(
        reloaded.lsp_workspace_opted_in("local", &root.to_string_lossy()),
        Some(true)
    );

    // Disabling persists false and shuts down the server.
    cx.update(|cx| {
        LspStore::set_workspace_enabled(HostId::LOCAL, "local", &root, false, cx);
    });
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file, "rust", cx)
                .is_some_and(|s| !s.active)
        })
    });
    let reloaded = lyrel_ui_base::config::Config::load();
    assert_eq!(
        reloaded.lsp_workspace_opted_in("local", &root.to_string_lossy()),
        Some(false)
    );
}

#[gpui_kit::test]
fn multi_server_aggregates_diagnostics_code_actions_workspace_symbols_and_routes_formatter(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.lsp_languages.insert(
            "python".into(),
            LspLanguageConfig {
                primary: Some("pyright".into()),
                additional: vec!["ruff".into()],
                formatter: Some("ruff".into()),
            },
        );
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("pyproj");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
    let file = root.join("app.py");
    std::fs::write(&file, "x = 1\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("pyright-langserver", "/bin/pyright-langserver");
    host.register_executable("ruff", "/bin/ruff");
    let spawned = install_spawner(&host);

    let (window, input, _popups, buf) =
        make_buffer(cx, host.clone(), file.clone(), "python", "x = 1\n");
    let buf_id = buf.id;
    cx.update(|cx| LspStore::sync_window(EntityId::from(102u64), vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 2);
    let mut list = std::mem::take(&mut *spawned.lock().unwrap());
    let mut pyright = None;
    let mut ruff = None;
    for (spec, srv) in list.drain(..) {
        if spec.program.contains("pyright") {
            pyright = Some(srv);
        } else if spec.program.contains("ruff") {
            ruff = Some(srv);
        }
    }
    let mut pyright = pyright.expect("pyright spawned");
    let mut ruff = ruff.expect("ruff spawned");

    // Both advertise codeAction, workspaceSymbol, and formatting; pyright also advertises hover.
    let pyright_caps = ServerCapabilities {
        hover_provider: Some(lsp_types::HoverProviderCapability::Simple(true)),
        document_formatting_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        ..Default::default()
    };
    let ruff_caps = ServerCapabilities {
        document_formatting_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        ..Default::default()
    };
    pyright.handshake(cx, pyright_caps);
    ruff.handshake(cx, ruff_caps);

    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file, "python", cx).is_some_and(|s| {
                s.servers.len() == 2
                    && s.servers
                        .iter()
                        .all(|srv| srv.state == ServerEntryState::Running)
            })
        })
    });

    // 1. Primary capability routing vs explicit formatter override.
    cx.update(|cx| {
        let hover_ctx = LspStore::context_for_capability(
            HostId::LOCAL,
            &file,
            buf_id,
            LspCapability::Hover,
            Freshen::Skip,
            None,
            cx,
        )
        .unwrap();
        assert_eq!(hover_ctx.server_id, "pyright");

        let fmt_ctx = LspStore::context_for_capability(
            HostId::LOCAL,
            &file,
            buf_id,
            LspCapability::Formatting,
            Freshen::Skip,
            None,
            cx,
        )
        .unwrap();
        assert_eq!(
            fmt_ctx.server_id, "ruff",
            "explicit formatter override routes Formatting to ruff"
        );

        let ws_ctxs = LspStore::contexts_for_capability(
            HostId::LOCAL,
            &file,
            buf_id,
            LspCapability::WorkspaceSymbol,
            Freshen::Skip,
            None,
            cx,
        );
        let ws_ids: Vec<&str> = ws_ctxs.iter().map(|c| c.server_id.as_str()).collect();
        assert_eq!(ws_ids, ["pyright", "ruff"]);
    });

    // 2. Aggregated labeled diagnostics from both servers.
    let file_uri = path_to_uri_for_host(&file, host.separator()).unwrap();
    pyright.notify(
        "textDocument/publishDiagnostics",
        json!({
            "uri": file_uri.as_str(),
            "diagnostics": [{
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } },
                "severity": 1,
                "message": "type mismatch"
            }]
        }),
    );
    ruff.notify(
        "textDocument/publishDiagnostics",
        json!({
            "uri": file_uri.as_str(),
            "diagnostics": [{
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } },
                "severity": 2,
                "message": "unused variable"
            }]
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file, "python", cx)
                .is_some_and(|s| s.errors == 1 && s.warnings == 1)
        })
    });

    cx.update(|cx| {
        let snap = LspStore::workspace_snapshot(HostId::LOCAL, &file, "python", cx).unwrap();
        assert_eq!(snap.capsule_label(), "Pyright +1 · 1E 1W");
        let all_diags = LspStore::diagnostics_snapshot(cx);
        assert_eq!(all_diags.len(), 1);
        let sources: Vec<&str> = all_diags[0]
            .1
            .iter()
            .filter_map(|d| d.source.as_deref())
            .collect();
        assert!(sources.contains(&"Pyright"), "sources: {sources:?}");
        assert!(sources.contains(&"Ruff"), "sources: {sources:?}");
    });

    // 3. Aggregated code actions across both servers with server attribution.
    let provider = cx.update(|cx| input.read(cx).lsp().code_action_providers[0].clone());
    let task = window
        .update(cx, |_, window, cx| {
            provider.code_actions(input.clone(), 0..1, window, cx)
        })
        .unwrap();

    // Answer codeAction on both servers (draining any earlier notifications).
    let answer_code_action =
        |cx: &mut TestAppContext, srv: &mut InMemoryFakeServer, title: &str| loop {
            let msg = srv.next(cx);
            if msg["method"] == "textDocument/codeAction" {
                let actions = vec![CodeActionOrCommand::CodeAction(CodeAction {
                    title: title.to_owned(),
                    ..Default::default()
                })];
                srv.respond_ok(msg["id"].clone(), serde_json::to_value(actions).unwrap());
                break;
            }
        };
    answer_code_action(cx, &mut pyright, "Add type annotation");
    answer_code_action(cx, &mut ruff, "Remove unused variable");

    let result_slot: Arc<Mutex<Option<Vec<CodeAction>>>> = Arc::new(Mutex::new(None));
    let slot_bg = result_slot.clone();
    cx.update(|cx| {
        cx.spawn(async move |_| {
            let actions = task.await.unwrap();
            *slot_bg.lock().unwrap() = Some(actions);
        })
        .detach();
    });
    pump_until(cx, |_| result_slot.lock().unwrap().is_some());
    let actions = result_slot.lock().unwrap().take().unwrap();
    let titles: Vec<&str> = actions.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Add type annotation (Pyright)",
            "Remove unused variable (Ruff)"
        ]
    );
}

#[gpui_kit::test]
fn work_done_progress_notifications_update_capsule_summary(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("prog");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"p\"\n").unwrap();
    let file = root.join("lib.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (_w, _i, _p, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", "fn main() {}\n");
    cx.update(|cx| LspStore::sync_window(EntityId::from(103u64), vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_, mut srv) = spawned.lock().unwrap().remove(0);
    let init = srv.handshake(cx, ServerCapabilities::default());
    assert_eq!(
        init["params"]["capabilities"]["window"]["workDoneProgress"],
        json!(true)
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Begin progress.
    srv.notify(
        "$/progress",
        json!({
            "token": "ra-index",
            "value": { "kind": "begin", "title": "Indexing", "percentage": 10 }
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file, "rust", cx)
                .is_some_and(|s| s.capsule_label() == "rust-analyzer · Indexing 10%")
        })
    });

    // Report progress.
    srv.notify(
        "$/progress",
        json!({
            "token": "ra-index",
            "value": { "kind": "report", "percentage": 75 }
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file, "rust", cx)
                .is_some_and(|s| s.capsule_label() == "rust-analyzer · Indexing 75%")
        })
    });

    // End progress -> returns to normal running label.
    srv.notify(
        "$/progress",
        json!({
            "token": "ra-index",
            "value": { "kind": "end" }
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file, "rust", cx)
                .is_some_and(|s| s.capsule_label() == "rust-analyzer · 0E 0W")
        })
    });
}

#[gpui_kit::test]
fn idle_shutdown_stops_server_after_configured_duration(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.lsp_idle_shutdown_secs = Some(2);
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("idle");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"i\"\n").unwrap();
    let file = root.join("lib.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (_w, _i, _p, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", "fn main() {}\n");
    let app_id = EntityId::from(104u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(cx, ServerCapabilities::default());
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Close the last document -> idle timer starts (2s).
    cx.update(|cx| LspStore::sync_window(app_id, Vec::new(), cx));
    cx.background_executor.advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| cx.global::<LspStore>().servers.len()),
        1,
        "server still alive before idle timeout elapses"
    );

    // Advance past idle timeout -> server shuts down.
    cx.background_executor.advance_clock(Duration::from_secs(2));
    pump_until(cx, |cx| {
        // Answer the shutdown request whenever the client writer thread delivers
        // it, and keep stepping the fake clock so shutdown_server's 50ms reap
        // timers can never stall if armed after an earlier advance_clock.
        while let Some(msg) = srv.try_next() {
            if msg["method"] == "shutdown" {
                srv.respond_ok(msg["id"].clone(), Value::Null);
                srv.crash();
                break;
            }
        }
        cx.background_executor
            .advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update(|cx| cx.global::<LspStore>().servers.is_empty())
    });
    assert!(srv.was_killed() || cx.update(|cx| cx.global::<LspStore>().servers.is_empty()));
}

#[gpui_kit::test]
fn crash_reaches_down_and_manual_restart_recovers(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("crash");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"c\"\n").unwrap();
    let file = root.join("lib.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (_w, _i, _p, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", "fn main() {}\n");
    cx.update(|cx| LspStore::sync_window(EntityId::from(105u64), vec![buf], cx));

    // Crash MAX_CRASHES (3) times after initializing -> server enters Phase::Dead.
    for attempt in 1..=MAX_CRASHES {
        pump_until(cx, |_| !spawned.lock().unwrap().is_empty());
        let (_, mut srv) = spawned.lock().unwrap().remove(0);
        srv.handshake(cx, ServerCapabilities::default());
        pump_until(cx, |cx| {
            cx.update(|cx| {
                matches!(
                    LspStore::status(HostId::LOCAL, &file, "rust", cx),
                    Some(LspStatus::Running { .. })
                )
            })
        });
        srv.crash();
        if attempt < MAX_CRASHES {
            pump_until(cx, |cx| {
                cx.update(|cx| {
                    matches!(
                        LspStore::status(HostId::LOCAL, &file, "rust", cx),
                        Some(LspStatus::Starting(_))
                    )
                })
            });
            cx.background_executor
                .advance_clock(Duration::from_secs(attempt as u64 + 1));
        }
    }

    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Down(_))
            )
        })
    });

    // Manual restart from capsule menu recovers the Dead server.
    let key = ServerKey::new(HostId::LOCAL, "rust-analyzer", root.clone());
    cx.update(|cx| LspStore::restart_server(&key, cx));
    pump_until(cx, |_| !spawned.lock().unwrap().is_empty());
    let (_, mut recovered) = spawned.lock().unwrap().remove(0);
    recovered.handshake(cx, ServerCapabilities::default());
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });
}

// ---- Legacy Store Invariants ----

mod harness {
    use std::io::Read as _;

    use gpui_kit::component::input::EditorState;
    use gpui_kit::{Entity, TestAppContext, WindowHandle};

    use super::super::*;
    use crate::lsp::rpc::FrameReader;

    pub(super) struct FakeServer {
        frames: FrameReader,
        from_client: std::io::PipeReader,
        _to_client: std::io::PipeWriter,
    }

    impl FakeServer {
        pub(super) fn next(&mut self) -> Value {
            let mut chunk = [0u8; 4096];
            loop {
                if let Some(body) = self.frames.next_frame() {
                    return serde_json::from_slice(&body).unwrap();
                }
                let n = self.from_client.read(&mut chunk).unwrap();
                assert!(n > 0, "the client closed its end");
                self.frames.push(&chunk[..n]);
            }
        }
    }

    pub(super) struct Setup {
        pub(super) window: WindowHandle<EditorState>,
        pub(super) owner_id: BufferId,
        pub(super) owner: Entity<EditorState>,
        pub(super) other: Entity<EditorState>,
        pub(super) host: SharedHost,
        pub(super) path: PathBuf,
        pub(super) server: FakeServer,
    }

    pub(super) fn setup(cx: &mut TestAppContext) -> Setup {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let window = cx.add_window(|window, cx| {
            EditorState::new(window, cx)
                .language("rust")
                .default_value("fn foo() {}\n")
        });
        let owner = window.root(cx).unwrap();
        let owner_id = BufferId::new();
        let other = window
            .update(cx, |_, window, cx| {
                cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language("rust")
                        .default_value("fn foo() { /* the other window's edit */ }\n")
                })
            })
            .unwrap();
        let host = lyrel_host::local::new();
        let path = test_path("/tmp/lyrel-lsp-test/src/lib.rs");
        let (client_reads, server_writes) = std::io::pipe().unwrap();
        let (server_reads, client_writes) = std::io::pipe().unwrap();
        let (client, _events) =
            LspClient::from_streams("fake", client_reads, client_writes).unwrap();
        client.finish_initialization();
        let mut server = FakeServer {
            frames: FrameReader::default(),
            from_client: server_reads,
            _to_client: server_writes,
        };
        server.next();
        let root = test_path("/tmp/lyrel-lsp-test");
        let key = ServerKey::new(HostId::LOCAL, "rust-analyzer", root.clone());
        let cfg = lyrel_foundation::core::config::Config::default();
        let spec = servers::effective_server_spec("rust-analyzer", &cfg).unwrap();
        cx.update(|cx| {
            LspStore::ensure(cx);
            let text = owner.read(cx).text().clone();
            let store = cx.global_mut::<LspStore>();
            store.servers.insert(
                key.clone(),
                Server {
                    spec,
                    host: host.clone(),
                    label: "fake".into(),
                    generation: 1,
                    phase: Phase::Running,
                    client: Some(client),
                    caps: Rc::new(lsp_types::ServerCapabilities::default()),
                    encoding: Encoding::Utf16,
                    crashes: Vec::new(),
                    idle_seq: 0,
                    progress: BTreeMap::new(),
                    watched_file_registrations: HashMap::new(),
                    _tasks: Vec::new(),
                },
            );
            store.docs.insert(
                DocKey::new(HostId::LOCAL, path.clone()),
                Doc {
                    host: host.clone(),
                    host_key: "local".into(),
                    uri: path_to_uri(&path).unwrap(),
                    language: "rust".to_owned(),
                    language_id: "rust",
                    workspace_root: Some(root),
                    host_supported: true,
                    discovered_servers: Vec::new(),
                    servers: vec![key],
                    formatter_server_id: None,
                    version: 0,
                    discovery_seq: 1,
                    subscribers: vec![DocSubscriber {
                        app_id: owner.entity_id(),
                        buffer_id: owner_id,
                        input: owner.downgrade(),
                        popups: WeakEntity::new_invalid(),
                        app: WeakEntity::new_invalid(),
                        window: Some(window.into()),
                        gutter_decorations: None,
                        highlights: None,
                        last_cursor: None,
                        highlight_seq: 0,
                        highlight_task: None,
                        _cursor_observe: None,
                    }],
                    writer: Some((owner.entity_id(), owner_id)),
                    baseline: text.clone(),
                    diverged: false,
                    sent: Some(text),
                    pending_edits: Vec::new(),
                    needs_full_sync: false,
                    dirty: false,
                    change_seq: 0,
                    symbols_seq: 0,
                    symbols_task: None,
                    diagnostics_by_server: HashMap::new(),
                    problems: (0, 0),
                },
            );
        });
        Setup {
            window,
            owner_id,
            owner,
            other,
            host,
            path,
            server,
        }
    }
}

#[gpui_kit::test]
fn a_buffer_that_does_not_own_the_document_never_syncs(cx: &mut gpui_kit::TestAppContext) {
    let mut s = harness::setup(cx);
    cx.update(|cx| {
        let other_text = s.other.read(cx).text().clone();
        let refused = LspStore::context(
            HostId::LOCAL,
            &s.path,
            BufferId::new(),
            Freshen::Text(&other_text),
            None,
            cx,
        );
        assert!(refused.is_none(), "a non-owner gets no server");

        let owner_text = gpui_kit::component::Rope::from("fn foo() { owner(); }\n");
        let allowed = LspStore::context(
            HostId::LOCAL,
            &s.path,
            s.owner_id,
            Freshen::Text(&owner_text),
            None,
            cx,
        );
        assert!(allowed.is_some());
    });
    let change = s.server.next();
    assert_eq!(change["method"], "textDocument/didChange");
    assert_eq!(
        change["params"]["contentChanges"][0]["text"],
        "fn foo() { owner(); }\n"
    );
}

#[test]
fn an_edit_is_stale_when_a_file_it_touches_changed_opened_or_closed() {
    let rope = gpui_kit::component::Rope::from;
    let (a, b, c) = (
        PathBuf::from("/a"),
        PathBuf::from("/b"),
        PathBuf::from("/c"),
    );
    let baseline = HashMap::from([(a.clone(), rope("x")), (b.clone(), rope("y"))]);
    let targets = vec![a.clone(), c.clone()];
    let now = HashMap::from([(a.clone(), rope("x")), (b.clone(), rope("typed"))]);
    assert_eq!(
        first_stale(&targets, &now, &baseline),
        None,
        "only targets count"
    );
    let now = HashMap::from([(a.clone(), rope("x!"))]);
    assert_eq!(first_stale(&targets, &now, &baseline), Some(a.clone()));
    let now = HashMap::from([(a.clone(), rope("x")), (c.clone(), rope("z"))]);
    assert_eq!(first_stale(&targets, &now, &baseline), Some(c.clone()));
    assert_eq!(first_stale(&targets, &HashMap::new(), &baseline), Some(a));
}

#[gpui_kit::test]
fn a_workspace_edit_for_a_changed_buffer_is_not_applied(cx: &mut gpui_kit::TestAppContext) {
    let s = harness::setup(cx);
    let rename = |cx: &mut gpui_kit::App, baseline| {
        let edit = WorkspaceEdit {
            changes: Some(HashMap::from([(
                path_to_uri(&s.path).unwrap(),
                vec![TextEdit {
                    range: Range::new(Position::new(0, 3), Position::new(0, 6)),
                    new_text: "bar".into(),
                }],
            )])),
            ..Default::default()
        };
        apply_workspace_edit(s.host.clone(), edit, Encoding::Utf16, Some(baseline), cx)
    };

    let baseline = cx.update(|cx| LspStore::snapshot(HostId::LOCAL, cx));
    s.window
        .update(cx, |state, window, cx| {
            state.set_value("fn foo() { typed }\n", window, cx)
        })
        .unwrap();
    assert!(!cx.update(|cx| rename(cx, baseline)));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| s.owner.read(cx).text().to_string()),
        "fn foo() { typed }\n"
    );

    let baseline = cx.update(|cx| LspStore::snapshot(HostId::LOCAL, cx));
    assert!(cx.update(|cx| rename(cx, baseline)));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| s.owner.read(cx).text().to_string()),
        "fn bar() { typed }\n"
    );
}

#[gpui_kit::test]
fn turning_lsp_back_on_offers_every_window_again(cx: &mut gpui_kit::TestAppContext) {
    use std::cell::Cell;
    cx.update(|cx| cx.set_global(lyrel_ui_base::config::Config::default()));
    let asked = Rc::new(Cell::new(0));
    let window_gone = Rc::new(Cell::new(false));
    cx.update(|cx| {
        let asked = asked.clone();
        LspStore::register_window(
            EntityId::from(1u64),
            Rc::new(move |_| {
                asked.set(asked.get() + 1);
                true
            }),
            cx,
        );
        let gone = window_gone.clone();
        LspStore::register_window(
            EntityId::from(2u64),
            Rc::new(move |_| {
                gone.set(true);
                false
            }),
            cx,
        );
    });
    let set = |cx: &mut gpui_kit::TestAppContext, on: bool| {
        cx.update(|cx| {
            cx.update_global::<lyrel_ui_base::config::Config, _>(|c, _| {
                let mode = if on {
                    LspActivationMode::OnDemand
                } else {
                    LspActivationMode::Off
                };
                c.lsp_local_mode = mode;
                c.lsp_remote_mode = mode;
            })
        });
        cx.run_until_parked();
    };
    set(cx, false);
    assert_eq!(asked.get(), 0, "turning it off asks nobody");
    set(cx, true);
    assert_eq!(asked.get(), 1);
    assert!(window_gone.get());
    set(cx, false);
    set(cx, true);
    assert_eq!(asked.get(), 2);
    assert_eq!(cx.update(|cx| cx.global::<LspStore>().windows.len()), 1);
}

#[gpui_kit::test]
fn gutter_diagnostic_indicators_and_related_information_sync_with_publish_diagnostics(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_remote_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    // Verify initialize_params advertises relatedInformation capability.
    let cfg = lyrel_foundation::core::config::Config::default();
    let spec = servers::effective_server_spec("rust-analyzer", &cfg).unwrap();
    let init = initialize_params(Path::new("/repo"), '/', &spec, true);
    assert_eq!(
        init["capabilities"]["textDocument"]["publishDiagnostics"]["relatedInformation"],
        json!(true)
    );

    let backing = canonical_tempdir();
    std::fs::create_dir_all(backing.path().join("repo/src")).unwrap();
    std::fs::write(
        backing.path().join("repo/Cargo.toml"),
        "[package]\nname = \"g\"\n",
    )
    .unwrap();
    let content = "fn a() {}\nfn b() {}\nfn c() {}\n";
    std::fs::write(backing.path().join("repo/src/lib.rs"), content).unwrap();

    let host = FileHost::mapped(HostId(55), backing.path());
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let file = PathBuf::from("/repo/src/lib.rs");
    let (_win, _input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", content);
    let app_id = EntityId::from(77u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(cx, ServerCapabilities::default());
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId(55), &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Publish diagnostics on line 0 (warning + error) and line 2 (info) with relatedInformation.
    srv.notify(
        "textDocument/publishDiagnostics",
        json!({
            "uri": "file:///repo/src/lib.rs",
            "diagnostics": [
                {
                    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 2 } },
                    "severity": 2,
                    "message": "minor warning"
                },
                {
                    "range": { "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 4 } },
                    "severity": 1,
                    "message": "type mismatch",
                    "relatedInformation": [{
                        "location": {
                            "uri": "file:///repo/src/defs.rs",
                            "range": { "start": { "line": 4, "character": 0 }, "end": { "line": 4, "character": 5 } }
                        },
                        "message": "defined here"
                    }]
                },
                {
                    "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 2, "character": 2 } },
                    "severity": 3,
                    "message": "info note"
                }
            ]
        }),
    );

    pump_until(cx, |cx| {
        cx.update(|cx| LspStore::gutter_decoration_ranges(HostId(55), &file, cx).len() == 2)
    });

    cx.update(|cx| {
        let ranges = LspStore::gutter_decoration_ranges(HostId(55), &file, cx);
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0], 0..9);
        assert_eq!(ranges[1], 20..29);

        let snap = LspStore::diagnostics_snapshot(cx);
        let (_, diags) = snap.iter().find(|(p, _)| *p == file).unwrap();
        let err = diags
            .iter()
            .find(|d| d.severity == Some(lsp_types::DiagnosticSeverity::ERROR))
            .unwrap();
        assert_eq!(err.related_information.as_ref().map(Vec::len), Some(1));
        assert!(err.message.contains("- defs.rs:5: defined here"));
    });

    // Clearing diagnostics removes the gutter decorations.
    srv.notify(
        "textDocument/publishDiagnostics",
        json!({
            "uri": "file:///repo/src/lib.rs",
            "diagnostics": []
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| LspStore::gutter_decoration_ranges(HostId(55), &file, cx).is_empty())
    });
}

#[gpui_kit::test]
fn manual_signature_help_trigger_sends_invoked_request_and_opens_overloads(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_remote_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let backing = canonical_tempdir();
    std::fs::create_dir_all(backing.path().join("repo/src")).unwrap();
    std::fs::write(
        backing.path().join("repo/Cargo.toml"),
        "[package]\nname = \"s\"\n",
    )
    .unwrap();
    let content = "fn main() { foo(1); }\n";
    std::fs::write(backing.path().join("repo/src/lib.rs"), content).unwrap();

    let host = FileHost::mapped(HostId(56), backing.path());
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let file = PathBuf::from("/repo/src/lib.rs");
    let (win, input, popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", content);
    let panel = win
        .update(cx, |_, window, cx| {
            cx.new(|cx| crate::code_editor::EditorPanelState::new(window, cx))
        })
        .unwrap();
    let lsp_file = crate::code_editor::LspFile {
        id: buf.id,
        host: host.clone(),
        input: input.clone(),
        popups: popups.clone(),
        path: file.clone(),
        language: "rust".into(),
        indent: lyrel_document::text::Indent {
            hard_tabs: false,
            size: 4,
        },
    };

    let app_id = EntityId::from(78u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            signature_help_provider: Some(lsp_types::SignatureHelpOptions {
                trigger_characters: Some(vec!["(".into(), ",".into()]),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId(56), &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Place cursor inside `foo(1)` and let the popup observer sync, then trigger signature help manually.
    let cursor = content.find('1').unwrap();
    cx.update(|cx| {
        input.update(cx, |state, cx| {
            state.set_selected_range(cursor..cursor, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.lsp_trigger_signature_help_for_file(&lsp_file, Some(win.into()), cx);
        });
    });

    let req = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/signatureHelp" {
            break msg;
        }
    };
    assert_eq!(req["params"]["context"]["triggerKind"], json!(1));
    srv.respond_ok(
        req["id"].clone(),
        json!({
            "signatures": [
                { "label": "fn foo(x: i32)" },
                { "label": "fn foo(x: i32, y: i32)" }
            ],
            "activeSignature": 0,
            "activeParameter": 0
        }),
    );

    pump_until(cx, |cx| {
        cx.update(|cx| popups.read(cx).active_signature_index() == Some((0, 2)))
    });

    // Cycle overloads forward and backward via API.
    cx.update(|cx| {
        popups.update(cx, |p, cx| assert!(p.cycle_signature(1, cx)));
        assert_eq!(popups.read(cx).active_signature_index(), Some((1, 2)));
        assert!(
            popups
                .read(cx)
                .signature_markdown()
                .unwrap()
                .contains("2/2  fn foo(x: i32, y: i32)")
        );
        popups.update(cx, |p, cx| assert!(p.cycle_signature(1, cx)));
        assert_eq!(popups.read(cx).active_signature_index(), Some((0, 2)));
        popups.update(cx, |p, cx| assert!(p.cycle_signature(-1, cx)));
        assert_eq!(popups.read(cx).active_signature_index(), Some((1, 2)));
    });
}

// ---- #463: Semantic Tokens & Document Colors Tests ----

fn await_task<T: 'static>(cx: &mut TestAppContext, task: gpui_kit::Task<T>) -> T {
    let slot: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
    let out = slot.clone();
    cx.spawn(async move |_| {
        let val = task.await;
        *out.lock().unwrap() = Some(val);
    })
    .detach();
    pump_until(cx, |_| slot.lock().unwrap().is_some());
    slot.lock().unwrap().take().unwrap()
}

#[gpui_kit::test]
fn semantic_tokens_range_server_and_off_toggle(cx: &mut TestAppContext) {
    use lsp_types::{
        SemanticToken, SemanticTokenType, SemanticTokensLegend, SemanticTokensOptions,
        SemanticTokensServerCapabilities,
    };
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.editor_semantic_tokens = SemanticTokensMode::Combined;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("sem_range");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"sr\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    let source = "fn greet() -> Foo { Sortable<T> }\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (window, input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", source);
    let app_id = EntityId::from(4631u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);

    let init = srv.handshake(
        cx,
        ServerCapabilities {
            semantic_tokens_provider: Some(
                SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                    legend: SemanticTokensLegend {
                        token_types: vec![
                            SemanticTokenType::new("function"),
                            SemanticTokenType::new("class"),
                            SemanticTokenType::new("concept"),
                            SemanticTokenType::new("bracket"),
                        ],
                        token_modifiers: vec![],
                    },
                    range: Some(true),
                    full: None,
                    work_done_progress_options: Default::default(),
                }),
            ),
            ..Default::default()
        },
    );
    // Verify client advertises semanticTokens, colorProvider, typeDefinition, implementation,
    // documentHighlight, and prepareRename support.
    let td_caps = &init["params"]["capabilities"]["textDocument"];
    assert_eq!(td_caps["semanticTokens"]["requests"]["range"], true);
    assert!(td_caps["colorProvider"].is_object());
    assert_eq!(td_caps["typeDefinition"]["linkSupport"], true);
    assert_eq!(td_caps["implementation"]["linkSupport"], true);
    assert!(td_caps["documentHighlight"].is_object());
    assert_eq!(td_caps["rename"]["prepareSupport"], true);
    assert_eq!(
        init["params"]["capabilities"]["workspace"]["semanticTokens"]["refreshSupport"],
        true
    );

    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Fetch semantic tokens via the installed DocumentRangeSemanticTokensProvider.
    let provider = cx.update(|cx| {
        input
            .read(cx)
            .lsp()
            .semantic_tokens_provider
            .clone()
            .expect("semantic_tokens_provider installed")
    });
    let legend = provider.legend();
    let text = Rope::from(source);
    let task = window
        .update(cx, |_, window, cx| {
            provider.semantic_tokens(&text, 0..text.len(), window, cx)
        })
        .unwrap();

    // Drain notifications until textDocument/semanticTokens/range arrives.
    let req = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/semanticTokens/range" {
            break msg;
        }
    };
    // Include clangd's concept and bracket kinds alongside standard LSP kinds.
    srv.respond_ok(
        req["id"].clone(),
        json!({
            "data": [
                0, 3, 5, 0, 0,
                0, 11, 3, 1, 0,
                0, 6, 8, 2, 0,
                0, 8, 1, 3, 0
            ]
        }),
    );

    let tokens = await_task(cx, task).unwrap();
    assert_eq!(
        tokens
            .data
            .iter()
            .map(|token| (
                token.delta_start,
                token.length,
                legend.token_types[token.token_type as usize].as_str(),
            ))
            .collect::<Vec<_>>(),
        [
            (3, 5, "function"),
            (11, 3, "type"),
            (6, 8, "type"),
            (8, 1, "punctuation.bracket"),
        ],
    );
    assert_eq!(
        tokens.data[0],
        SemanticToken {
            delta_line: 0,
            delta_start: 3,
            length: 5,
            token_type: tokens.data[0].token_type,
            token_modifiers_bitset: 0,
        }
    );

    // Toggle editor_semantic_tokens to Off -> returns empty immediately with no RPC.
    cx.update(|cx| {
        cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
            cfg.editor_semantic_tokens = SemanticTokensMode::Off;
        });
    });
    cx.run_until_parked();

    let off_task = window
        .update(cx, |_, window, cx| {
            provider.semantic_tokens(&text, 0..text.len(), window, cx)
        })
        .unwrap();
    let off_tokens = await_task(cx, off_task).unwrap();
    assert!(
        off_tokens.data.is_empty(),
        "semantic tokens must clear immediately when mode is Off"
    );
    while let Some(msg) = srv.try_next() {
        assert_ne!(
            msg["method"], "textDocument/semanticTokens/range",
            "no semanticTokens request should be sent when Off"
        );
    }
}

#[gpui_kit::test]
fn semantic_tokens_full_only_server_caches_and_refreshes(cx: &mut TestAppContext) {
    use lsp_types::{
        SemanticTokenType, SemanticTokensFullOptions, SemanticTokensLegend, SemanticTokensOptions,
        SemanticTokensServerCapabilities,
    };
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.editor_semantic_tokens = SemanticTokensMode::Combined;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("sem_full");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"sf\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    let source = "fn alpha() {}\nfn beta() {}\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (window, input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", source);
    let app_id = EntityId::from(4632u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            semantic_tokens_provider: Some(
                SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                    legend: SemanticTokensLegend {
                        token_types: vec![SemanticTokenType::new("function")],
                        token_modifiers: vec![],
                    },
                    range: None,
                    full: Some(SemanticTokensFullOptions::Bool(true)),
                    work_done_progress_options: Default::default(),
                }),
            ),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    let provider = cx.update(|cx| {
        input
            .read(cx)
            .lsp()
            .semantic_tokens_provider
            .clone()
            .expect("semantic_tokens_provider installed")
    });
    let text = Rope::from(source);
    let line0_end = "fn alpha() {}\n".len();

    // First request for line 0 triggers textDocument/semanticTokens/full.
    let task1 = window
        .update(cx, |_, window, cx| {
            provider.semantic_tokens(&text, 0..line0_end, window, cx)
        })
        .unwrap();
    let req1 = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/semanticTokens/full" {
            break msg;
        }
    };
    srv.respond_ok(
        req1["id"].clone(),
        json!({
            "data": [
                0, 3, 5, 0, 0,
                1, 3, 4, 0, 0
            ]
        }),
    );
    let line0_tokens = await_task(cx, task1).unwrap();
    assert_eq!(line0_tokens.data.len(), 1);
    assert_eq!(line0_tokens.data[0].delta_line, 0);
    assert_eq!(line0_tokens.data[0].delta_start, 3);
    assert_eq!(line0_tokens.data[0].length, 5);

    // Second request for line 1 hits cache — zero RPCs sent.
    let task2 = window
        .update(cx, |_, window, cx| {
            provider.semantic_tokens(&text, line0_end..text.len(), window, cx)
        })
        .unwrap();
    let line1_tokens = await_task(cx, task2).unwrap();
    assert_eq!(line1_tokens.data.len(), 1);
    assert_eq!(line1_tokens.data[0].delta_line, 1);
    assert_eq!(line1_tokens.data[0].delta_start, 3);
    assert_eq!(line1_tokens.data[0].length, 4);
    while let Some(msg) = srv.try_next() {
        assert_ne!(msg["method"], "textDocument/semanticTokens/full");
    }

    // Server sends workspace/semanticTokens/refresh -> cache is invalidated.
    srv.send(json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "workspace/semanticTokens/refresh",
        "params": null
    }));
    let reply = loop {
        cx.run_until_parked();
        if let Some(msg) = srv.try_next()
            && msg["id"] == 99
        {
            break msg;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(reply["result"], Value::Null);

    // Next request fetches fresh tokens from server.
    let task3 = window
        .update(cx, |_, window, cx| {
            provider.semantic_tokens(&text, 0..text.len(), window, cx)
        })
        .unwrap();
    let req3 = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/semanticTokens/full" {
            break msg;
        }
    };
    srv.respond_ok(req3["id"].clone(), json!({ "data": [0, 3, 5, 0, 0] }));
    let refreshed = await_task(cx, task3).unwrap();
    assert_eq!(refreshed.data.len(), 1);
}

#[gpui_kit::test]
fn document_color_provider_returns_inline_color_swatches(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("doc_color");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"dc\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    // Leading emoji takes 2 UTF-16 code units, 1 editor char.
    let source = "/* 🎨 */ #ff0080\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (window, input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", source);
    let app_id = EntityId::from(4633u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            color_provider: Some(lsp_types::ColorProviderCapability::Simple(true)),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    let provider = cx.update(|cx| {
        input
            .read(cx)
            .lsp()
            .document_color_provider
            .clone()
            .expect("document_color_provider installed")
    });
    let text = Rope::from(source);
    let task = window
        .update(cx, |_, window, cx| {
            provider.document_colors(&text, window, cx)
        })
        .unwrap();

    let req = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/documentColor" {
            break msg;
        }
    };
    // "/* 🎨 */ " is 10 UTF-16 units ("/* " = 3, "🎨" = 2, " */ " = 4 -> 9 UTF-16 units; 8 chars).
    // "#ff0080" is UTF-16 cols 9..16 -> editor char cols 8..15.
    srv.respond_ok(
        req["id"].clone(),
        json!([{
            "range": {
                "start": { "line": 0, "character": 9 },
                "end": { "line": 0, "character": 16 }
            },
            "color": { "red": 1.0, "green": 0.0, "blue": 0.5, "alpha": 1.0 }
        }]),
    );

    let colors = await_task(cx, task).unwrap();
    assert_eq!(colors.len(), 1);
    assert_eq!(colors[0].range.start, Position::new(0, 8));
    assert_eq!(colors[0].range.end, Position::new(0, 15));
    assert!((colors[0].color.red - 1.0).abs() < 1e-6);
    assert!((colors[0].color.blue - 0.5).abs() < 1e-6);
}

// ---- #463: Navigation (Type Definition, Implementation), prepareRename & Document Highlight ----

#[gpui_kit::test]
fn go_to_type_definition_and_implementation_navigate_to_target(cx: &mut TestAppContext) {
    use crate::code_editor::{DocumentBufferGroup, EditorPanelEvent, EditorPanelState};
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("nav_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"np\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    let types_file = root.join("src").join("types.rs");
    let impl_file = root.join("src").join("impls.rs");
    let source = "fn use_it(x: Foo) {}\n";
    std::fs::write(&file, source).unwrap();
    std::fs::write(&types_file, "pub struct Foo;\n").unwrap();
    std::fs::write(&impl_file, "impl Trait for Foo {}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let opened_locations: Arc<Mutex<Vec<(PathBuf, u32, u32)>>> = Arc::new(Mutex::new(Vec::new()));
    let opened_clone = opened_locations.clone();

    let window = cx.add_window(|_, _| EmptyView);
    let (panel, code) = window
        .update(cx, |_, window, cx| {
            let panel = cx.new(|cx| EditorPanelState::new(window, cx));
            cx.subscribe(&panel, move |_, _, ev: &EditorPanelEvent, _| {
                if let EditorPanelEvent::OpenLocationAt {
                    path, line, column, ..
                } = ev
                {
                    opened_clone
                        .lock()
                        .unwrap()
                        .push((path.clone(), *line, *column));
                }
            })
            .detach();
            let mut code = DocumentBufferGroup::default();
            let shared_host: SharedHost = host.clone();
            let path = file.clone();
            let indent = lyrel_document::text::detect_indent(source, "rust");
            panel.update(cx, |panel, cx| {
                let id = panel.buffers.create(
                    shared_host,
                    path,
                    None,
                    crate::code_editor::BufferKind::Text,
                    source.to_string(),
                    lyrel_document::text::TextFormat::default(),
                    lyrel_document::text::EditorConfig::default(),
                    indent,
                    None,
                    window,
                    cx,
                    |p: &mut EditorPanelState| &mut p.buffers,
                    |_, _, _| {},
                );
                code.files.push(id);
                code.active = 0;
                panel.lsp_sync_buffers(cx);
            });
            (panel, code)
        })
        .unwrap();

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            type_definition_provider: Some(lsp_types::TypeDefinitionProviderCapability::Simple(
                true,
            )),
            implementation_provider: Some(lsp_types::ImplementationProviderCapability::Simple(
                true,
            )),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // 1. Go to Type Definition
    window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.lsp_go_to_type_definition(&code, window, cx);
            });
        })
        .unwrap();
    let req_td = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/typeDefinition" {
            break msg;
        }
    };
    let types_uri = path_to_uri(&types_file).unwrap();
    srv.respond_ok(
        req_td["id"].clone(),
        json!({
            "uri": types_uri.as_str(),
            "range": {
                "start": { "line": 0, "character": 11 },
                "end": { "line": 0, "character": 14 }
            }
        }),
    );
    pump_until(cx, |_| opened_locations.lock().unwrap().len() == 1);
    assert_eq!(
        opened_locations.lock().unwrap()[0],
        (types_file.clone(), 1, 12)
    );

    // 2. Go to Implementation
    window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.lsp_go_to_implementation(&code, window, cx);
            });
        })
        .unwrap();
    let req_impl = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/implementation" {
            break msg;
        }
    };
    let impl_uri = path_to_uri(&impl_file).unwrap();
    srv.respond_ok(
        req_impl["id"].clone(),
        json!({
            "uri": impl_uri.as_str(),
            "range": {
                "start": { "line": 0, "character": 5 },
                "end": { "line": 0, "character": 10 }
            }
        }),
    );
    pump_until(cx, |_| opened_locations.lock().unwrap().len() == 2);
    assert_eq!(
        opened_locations.lock().unwrap()[1],
        (impl_file.clone(), 1, 6)
    );
}

#[gpui_kit::test]
fn prepare_rename_prefills_placeholder_and_rejects_null(cx: &mut TestAppContext) {
    use crate::code_editor::{DocumentBufferGroup, EditorPanelState};
    use gpui_kit::component::Root;
    use lyrel_ui_base::notification_history::{history, install};
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    cx.update(|cx| install(cx, dir.path().join("notifications.json")));
    let root = dir.path().join("prep_rename");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"pr\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    let source = "fn greet() {}\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let window = cx.add_window(|window, cx| {
        let view = cx.new(|_| EmptyView);
        Root::new(view, window, cx)
    });
    let (panel, code) = window
        .update(cx, |_, window, cx| {
            let panel = cx.new(|cx| EditorPanelState::new(window, cx));
            let mut code = DocumentBufferGroup::default();
            let shared_host: SharedHost = host.clone();
            let path = file.clone();
            let indent = lyrel_document::text::detect_indent(source, "rust");
            panel.update(cx, |panel, cx| {
                let id = panel.buffers.create(
                    shared_host,
                    path,
                    None,
                    crate::code_editor::BufferKind::Text,
                    source.to_string(),
                    lyrel_document::text::TextFormat::default(),
                    lyrel_document::text::EditorConfig::default(),
                    indent,
                    None,
                    window,
                    cx,
                    |p: &mut EditorPanelState| &mut p.buffers,
                    |_, _, _| {},
                );
                code.files.push(id);
                code.active = 0;
                panel.lsp_sync_buffers(cx);
            });
            (panel, code)
        })
        .unwrap();

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            rename_provider: Some(OneOf::Right(lsp_types::RenameOptions {
                prepare_provider: Some(true),
                work_done_progress_options: Default::default(),
            })),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // 1. Valid prepareRename with placeholder -> opens rename bar prefilled with placeholder.
    window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.lsp_rename_start(&code, window, cx);
            });
        })
        .unwrap();
    let req1 = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/prepareRename" {
            break msg;
        }
    };
    srv.respond_ok(
        req1["id"].clone(),
        json!({
            "range": {
                "start": { "line": 0, "character": 3 },
                "end": { "line": 0, "character": 8 }
            },
            "placeholder": "greet_placeholder"
        }),
    );
    pump_until(cx, |cx| cx.update(|cx| panel.read(cx).has_bar()));
    assert_eq!(
        cx.update(|cx| panel.read(cx).bar_input_value(cx)),
        Some("greet_placeholder".to_owned())
    );

    // 2. Dismiss bar and trigger prepareRename returning null -> rejected, bar stays closed.
    cx.update(|cx| panel.update(cx, |panel, cx| panel.dismiss_bar(cx)));
    assert!(!cx.update(|cx| panel.read(cx).has_bar()));

    window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.lsp_rename_start(&code, window, cx);
            });
        })
        .unwrap();
    let req2 = loop {
        let msg = srv.next(cx);
        if msg["method"] == "textDocument/prepareRename" {
            break msg;
        }
    };
    srv.respond_ok(req2["id"].clone(), Value::Null);
    pump_until(cx, |cx| {
        cx.update(|cx| {
            history(cx)
                .read(cx)
                .records()
                .any(|record| record.message() == t(L10nKey::LspRenameNotAllowed))
        })
    });
    assert!(
        !cx.update(|cx| panel.read(cx).has_bar()),
        "null prepareRename must reject rename without opening bar"
    );
}

#[gpui_kit::test]
fn document_highlight_decorates_matching_symbol_occurrences_and_clears(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("doc_hl");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"dh\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    let source = "let foo = 1;\nlet bar = foo + 2;\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (window, input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", source);
    let app_id = EntityId::from(4634u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            document_highlight_provider: Some(OneOf::Left(true)),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Move cursor onto `foo` (col 4).
    window
        .update(cx, |_, window, cx| {
            input.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(0, 4), window, cx);
            });
        })
        .unwrap();
    cx.executor()
        .advance_clock(HIGHLIGHT_DEBOUNCE + Duration::from_millis(20));

    let req1 = loop {
        cx.run_until_parked();
        if let Some(msg) = srv.try_next()
            && msg["method"] == "textDocument/documentHighlight"
        {
            break msg;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    srv.respond_ok(
        req1["id"].clone(),
        json!([
            {
                "range": {
                    "start": { "line": 0, "character": 4 },
                    "end": { "line": 0, "character": 7 }
                },
                "kind": 3
            },
            {
                "range": {
                    "start": { "line": 1, "character": 10 },
                    "end": { "line": 1, "character": 13 }
                },
                "kind": 2
            }
        ]),
    );

    pump_until(cx, |cx| {
        cx.update(|cx| LspStore::document_highlight_ranges(HostId::LOCAL, &file, cx).len() == 2)
    });
    let ranges = cx.update(|cx| LspStore::document_highlight_ranges(HostId::LOCAL, &file, cx));
    assert_eq!(ranges, vec![4..7, 23..26]);

    // Move cursor to whitespace -> server returns null -> highlights clear.
    window
        .update(cx, |_, window, cx| {
            input.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(0, 0), window, cx);
            });
        })
        .unwrap();
    cx.executor()
        .advance_clock(HIGHLIGHT_DEBOUNCE + Duration::from_millis(20));

    let req2 = loop {
        cx.run_until_parked();
        if let Some(msg) = srv.try_next()
            && msg["method"] == "textDocument/documentHighlight"
        {
            break msg;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    srv.respond_ok(req2["id"].clone(), Value::Null);

    pump_until(cx, |cx| {
        cx.update(|cx| LspStore::document_highlight_ranges(HostId::LOCAL, &file, cx).is_empty())
    });
}

// ---- #463: Auto Save & Explicit-Only Format on Save Tests ----

#[gpui_kit::test]
fn auto_save_saves_persisted_file_skips_untitled_and_skips_disk_conflict(cx: &mut TestAppContext) {
    use crate::code_editor::{BufferKind, DiskConflict, EditorPanelState};
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.editor_auto_save = true;
        cfg.lsp_local_mode = LspActivationMode::Off;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let persisted_path = dir.path().join("persisted.rs");
    let conflict_path = dir.path().join("conflict.rs");
    std::fs::write(&persisted_path, "fn old() {}\n").unwrap();
    std::fs::write(&conflict_path, "fn disk_version() {}\n").unwrap();

    let host: SharedHost = FileHost::new(HostId::LOCAL);
    let persisted_mtime = host.stat(&persisted_path).unwrap().mtime;
    let conflict_mtime = host.stat(&conflict_path).unwrap().mtime;

    let window = cx.add_window(|_, _| EmptyView);
    let (panel, persisted_id, untitled_id, conflict_id) = window
        .update(cx, |_, window, cx| {
            let panel = cx.new(|cx| {
                let mut p = EditorPanelState::new(window, cx);
                p.set_auto_save_delay(Duration::from_millis(40));
                p
            });
            let indent = lyrel_document::text::detect_indent("", "rust");
            let (p_id, u_id, c_id) = panel.update(cx, |panel, cx| {
                let p_id = panel
                    .buffers
                    .install(
                        host.clone(),
                        crate::code_editor::buffers::Loaded::Text {
                            path: persisted_path.clone(),
                            text: "fn old() {}\n".to_string(),
                            format: Default::default(),
                            config: Default::default(),
                            mtime: persisted_mtime,
                            version: lyrel_host::DocumentVersion::of_bytes(b"fn old() {}\n"),
                        },
                        window,
                        cx,
                        |p: &mut EditorPanelState| &mut p.buffers,
                        |p: &mut EditorPanelState, id, cx| p.schedule_auto_save(id, cx),
                    )
                    .0;
                let u_id = panel.buffers.create(
                    host.clone(),
                    PathBuf::new(),
                    Some(1),
                    BufferKind::Text,
                    "scratch\n".to_string(),
                    lyrel_document::text::TextFormat::default(),
                    lyrel_document::text::EditorConfig::default(),
                    indent,
                    None,
                    window,
                    cx,
                    |p: &mut EditorPanelState| &mut p.buffers,
                    |p: &mut EditorPanelState, id, cx| {
                        p.schedule_auto_save(id, cx);
                    },
                );
                let c_id = panel.buffers.create(
                    host.clone(),
                    conflict_path.clone(),
                    None,
                    BufferKind::Text,
                    "fn disk_version() {}\n".to_string(),
                    lyrel_document::text::TextFormat::default(),
                    lyrel_document::text::EditorConfig::default(),
                    indent,
                    conflict_mtime,
                    window,
                    cx,
                    |p: &mut EditorPanelState| &mut p.buffers,
                    |p: &mut EditorPanelState, id, cx| {
                        p.schedule_auto_save(id, cx);
                    },
                );
                // Mark conflict.rs as having an unresolved external disk conflict.
                panel.buffers.get_mut(c_id).unwrap().conflict =
                    Some(DiskConflict::Changed(conflict_mtime, None));
                (p_id, u_id, c_id)
            });
            (panel, p_id, u_id, c_id)
        })
        .unwrap();

    // Edit all three buffers (user edits emit InputEvent::Change -> note_edit + schedule_auto_save).
    window
        .update(cx, |_, window, cx| {
            use gpui_kit::EntityInputHandler as _;
            let (p_in, u_in, c_in) = {
                let p = panel.read(cx);
                (
                    p.buffers
                        .get(persisted_id)
                        .unwrap()
                        .input
                        .code()
                        .unwrap()
                        .clone(),
                    p.buffers
                        .get(untitled_id)
                        .unwrap()
                        .input
                        .code()
                        .unwrap()
                        .clone(),
                    p.buffers
                        .get(conflict_id)
                        .unwrap()
                        .input
                        .code()
                        .unwrap()
                        .clone(),
                )
            };
            p_in.update(cx, |s, cx| {
                let len = s.text().len();
                s.replace_text_in_range(Some(0..len), "fn updated() {}\n", window, cx);
            });
            u_in.update(cx, |s, cx| {
                let len = s.text().len();
                s.replace_text_in_range(Some(0..len), "scratch edited\n", window, cx);
            });
            c_in.update(cx, |s, cx| {
                let len = s.text().len();
                s.replace_text_in_range(Some(0..len), "fn local_edit() {}\n", window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| panel.read(cx).buffers.get(persisted_id).unwrap().dirty));
    assert!(cx.update(|cx| panel.read(cx).buffers.get(untitled_id).unwrap().dirty));
    assert!(cx.update(|cx| panel.read(cx).buffers.get(conflict_id).unwrap().dirty));

    // Advance past auto-save delay.
    cx.executor().advance_clock(Duration::from_millis(80));
    pump_until(cx, |cx| {
        cx.update(|cx| !panel.read(cx).buffers.get(persisted_id).unwrap().dirty)
    });

    // 1. Persisted buffer auto-saved cleanly.
    assert_eq!(
        std::fs::read_to_string(&persisted_path).unwrap(),
        "fn updated() {}\n"
    );
    // 2. Untitled buffer was NEVER auto-saved and opened no bar.
    assert!(cx.update(|cx| panel.read(cx).buffers.get(untitled_id).unwrap().dirty));
    assert!(!cx.update(|cx| panel.read(cx).has_bar()));
    // 3. Conflicted buffer was NEVER auto-saved and disk content is intact.
    assert!(cx.update(|cx| panel.read(cx).buffers.get(conflict_id).unwrap().dirty));
    assert_eq!(
        std::fs::read_to_string(&conflict_path).unwrap(),
        "fn disk_version() {}\n"
    );
}

#[gpui_kit::test]
fn format_on_save_runs_strictly_on_explicit_save_and_falls_back_on_timeout(
    cx: &mut TestAppContext,
) {
    use crate::code_editor::EditorPanelState;
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.editor_auto_save = true;
        cfg.editor_format_on_save = true;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("fmt_save");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"fs\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    std::fs::write(&file, "fn a(){}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);
    let mtime = host.stat(&file).unwrap().mtime;

    let window = cx.add_window(|_, _| EmptyView);
    let (panel, buf_id) = window
        .update(cx, |_, window, cx| {
            let panel = cx.new(|cx| {
                let mut p = EditorPanelState::new(window, cx);
                p.set_auto_save_delay(Duration::from_millis(40));
                // Give step 2 plenty of headroom under loaded CI runners; step 3
                // tightens this to 80ms right before testing timeout fallback.
                p.set_format_on_save_timeout(Duration::from_secs(5));
                p
            });
            let id = panel.update(cx, |panel, cx| {
                let id = panel
                    .buffers
                    .install(
                        host.clone(),
                        crate::code_editor::buffers::Loaded::Text {
                            path: file.clone(),
                            text: "fn a(){}\n".to_string(),
                            format: Default::default(),
                            config: Default::default(),
                            mtime,
                            version: lyrel_host::DocumentVersion::of_bytes(b"fn a(){}\n"),
                        },
                        window,
                        cx,
                        |p: &mut EditorPanelState| &mut p.buffers,
                        |p: &mut EditorPanelState, id, cx| p.schedule_auto_save(id, cx),
                    )
                    .0;
                panel.lsp_sync_buffers(cx);
                id
            });
            (panel, id)
        })
        .unwrap();

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            document_formatting_provider: Some(OneOf::Left(true)),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    let input = cx.update(|cx| {
        panel
            .read(cx)
            .buffers
            .get(buf_id)
            .unwrap()
            .input
            .code()
            .unwrap()
            .clone()
    });

    // 1. Auto save MUST NOT invoke textDocument/formatting.
    window
        .update(cx, |_, window, cx| {
            use gpui_kit::EntityInputHandler as _;
            input.update(cx, |s, cx| {
                let len = s.text().len();
                s.replace_text_in_range(Some(0..len), "fn b(){}\n", window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| panel.read(cx).buffers.get(buf_id).unwrap().dirty));
    cx.executor().advance_clock(Duration::from_millis(80));
    pump_until(cx, |cx| {
        cx.update(|cx| !panel.read(cx).buffers.get(buf_id).unwrap().dirty)
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn b(){}\n");
    while let Some(msg) = srv.try_next() {
        assert_ne!(
            msg["method"], "textDocument/formatting",
            "Auto save must NEVER trigger textDocument/formatting"
        );
    }

    // 2. Explicit save (Cmd+S / Ctrl+S) invokes textDocument/formatting and writes formatted output.
    window
        .update(cx, |_, window, cx| {
            use gpui_kit::EntityInputHandler as _;
            input.update(cx, |s, cx| {
                let len = s.text().len();
                s.replace_text_in_range(Some(0..len), "fn c(){}\n", window, cx);
            });
            panel.update(cx, |panel, cx| {
                panel.save(buf_id, false, &root, window, cx);
            });
        })
        .unwrap();
    let fmt_req = wait_for_method(cx, &mut srv, "textDocument/formatting");
    srv.respond_ok(
        fmt_req["id"].clone(),
        json!([{
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 0, "character": 8 }
            },
            "newText": "fn c() {}"
        }]),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| !panel.read(cx).buffers.get(buf_id).unwrap().dirty)
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn c() {}\n");

    // 3. Explicit save when formatter times out falls back gracefully and saves unformatted.
    window
        .update(cx, |_, window, cx| {
            use gpui_kit::EntityInputHandler as _;
            input.update(cx, |s, cx| {
                let len = s.text().len();
                s.replace_text_in_range(Some(0..len), "fn d(){}\n", window, cx);
            });
            panel.update(cx, |panel, cx| {
                panel.set_format_on_save_timeout(Duration::from_millis(80));
                panel.save(buf_id, false, &root, window, cx);
            });
        })
        .unwrap();
    let _timeout_req = wait_for_method(cx, &mut srv, "textDocument/formatting");
    // Intentionally do NOT respond — wait for bounded timeout (80ms) to expire.
    // Note: LspClient::request_inner uses `smol::Timer::after(timeout)` (real wall clock),
    // so pump_until waits ~80ms real time for the fallback write.
    pump_until(cx, |cx| {
        cx.update(|cx| !panel.read(cx).buffers.get(buf_id).unwrap().dirty)
    });
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "fn d(){}\n",
        "timed-out format on save must fall back to saving unformatted"
    );
}

// ---- End-to-End Tests (#462) ----

fn wait_for_method(
    cx: &mut TestAppContext,
    server: &mut InMemoryFakeServer,
    method: &str,
) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    loop {
        cx.run_until_parked();
        while let Some(msg) = server.try_next() {
            if msg["method"] == method {
                return msg;
            }
            seen.push(msg["method"].as_str().unwrap_or("<resp>").to_owned());
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for LSP message `{method}`; saw: {seen:?}"
        );
        cx.executor().advance_clock(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_cancel_and_next(
    cx: &mut TestAppContext,
    server: &mut InMemoryFakeServer,
    expected_cancel_id: &Value,
    expected_method: &str,
) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut saw_cancel = false;
    let mut next_req: Option<Value> = None;
    let mut seen = Vec::new();
    loop {
        cx.run_until_parked();
        while let Some(msg) = server.try_next() {
            if msg["method"] == "$/cancelRequest" && &msg["params"]["id"] == expected_cancel_id {
                saw_cancel = true;
            } else if msg["method"] == expected_method && next_req.is_none() {
                next_req = Some(msg);
            } else {
                seen.push(msg["method"].as_str().unwrap_or("<resp>").to_owned());
            }
        }
        if saw_cancel && let Some(req) = next_req {
            return req;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for `$/cancelRequest` (id={expected_cancel_id}) and `{expected_method}`; saw_cancel={saw_cancel}, has_next={}, other={seen:?}",
            next_req.is_some()
        );
        cx.executor().advance_clock(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn incremental_did_change_sends_ranges_when_supported_and_falls_back_to_full(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        // Attach two servers to Python: pyright (INCREMENTAL) + ruff (FULL).
        cfg.lsp_languages.insert(
            "python".into(),
            LspLanguageConfig {
                primary: Some("pyright".into()),
                additional: vec!["ruff".into()],
                formatter: None,
            },
        );
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("pyproj");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"p\"\n").unwrap();
    let file = root.join("app.py");
    let initial = "def greet():\n    return \"hello\"\n";
    std::fs::write(&file, initial).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("pyright-langserver", "/bin/pyright-langserver");
    host.register_executable("ruff", "/bin/ruff");
    let spawned = install_spawner(&host);

    let (win, input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "python", initial);
    let buf_id = buf.id;
    // Subscribe to real `gpui-kit` `InputEditsEvent` just like `EditorBuffers`.
    let edits_path = file.clone();
    let _edits_sub = cx.update(|cx| {
        cx.subscribe(
            &input,
            move |_, ev: &gpui_kit::component::input::InputEditsEvent, cx| {
                LspStore::edited_with_edits(
                    buf_id,
                    HostId::LOCAL,
                    &edits_path,
                    ev.edits().to_vec(),
                    cx,
                );
            },
        )
    });

    let app_id = EntityId::from(46201u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));
    pump_until(cx, |_| spawned.lock().unwrap().len() == 2);

    let mut servers_map: HashMap<String, InMemoryFakeServer> = spawned
        .lock()
        .unwrap()
        .drain(..)
        .map(|(spec, srv)| (spec.program, srv))
        .collect();
    let mut inc_srv = servers_map.remove("/bin/pyright-langserver").unwrap();
    let mut full_srv = servers_map.remove("/bin/ruff").unwrap();

    inc_srv.handshake(
        cx,
        ServerCapabilities {
            text_document_sync: Some(lsp_types::TextDocumentSyncCapability::Kind(
                TextDocumentSyncKind::INCREMENTAL,
            )),
            ..Default::default()
        },
    );
    full_srv.handshake(
        cx,
        ServerCapabilities {
            text_document_sync: Some(lsp_types::TextDocumentSyncCapability::Kind(
                TextDocumentSyncKind::FULL,
            )),
            ..Default::default()
        },
    );

    wait_for_method(cx, &mut inc_srv, "textDocument/didOpen");
    wait_for_method(cx, &mut full_srv, "textDocument/didOpen");

    // Apply a single-word edit via `EditorState::insert` at the end of line 0.
    win.update(cx, |_, window, cx| {
        input.update(cx, |state, cx| {
            let offset = "def greet".len();
            state.set_cursor_position(
                gpui_kit::component::input::Position::new(0, offset as u32),
                window,
                cx,
            );
            state.insert("_world", window, cx);
        });
    })
    .unwrap();

    // Incremental server receives a ranged edit containing only `_world`.
    let inc_change = wait_for_method(cx, &mut inc_srv, "textDocument/didChange");
    let inc_changes = inc_change["params"]["contentChanges"].as_array().unwrap();
    assert_eq!(inc_changes.len(), 1);
    assert!(
        inc_changes[0]["range"].is_object(),
        "incremental server must receive a ranged change: {inc_change}"
    );
    assert_eq!(inc_changes[0]["text"], "_world");
    assert_eq!(inc_changes[0]["range"]["start"]["line"], 0);
    assert_eq!(inc_changes[0]["range"]["start"]["character"], 9);
    assert_eq!(inc_changes[0]["range"]["end"]["line"], 0);
    assert_eq!(inc_changes[0]["range"]["end"]["character"], 9);

    // Full-sync server receives the full file text with no `range`.
    let full_change = wait_for_method(cx, &mut full_srv, "textDocument/didChange");
    let full_changes = full_change["params"]["contentChanges"].as_array().unwrap();
    assert_eq!(full_changes.len(), 1);
    assert!(
        full_changes[0].get("range").is_none() || full_changes[0]["range"].is_null(),
        "full-sync server must not receive a range: {full_change}"
    );
    assert_eq!(
        full_changes[0]["text"],
        "def greet_world():\n    return \"hello\"\n"
    );
}

#[gpui_kit::test]
fn superseded_requests_send_cancel_request_and_two_windows_isolate_workspace_symbols(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("cancel_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"c\"\n").unwrap();
    let file_a = root.join("src").join("lib.rs");
    let file_b = root.join("src").join("other.rs");
    std::fs::write(&file_a, "fn alpha() { foo(1, 2); }\n").unwrap();
    std::fs::write(&file_b, "pub fn beta() {}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    // Build two independent `EditorPanelState` windows viewing `file_a`.
    let make_panel = |cx: &mut TestAppContext| {
        let win = cx.add_window(|_, _| EmptyView);
        let (panel, buf_id) = win
            .update(cx, |_, window, cx| {
                let mut created_id = BufferId::new();
                let panel = cx.new(|cx| {
                    let mut panel = crate::code_editor::EditorPanelState::new(window, cx);
                    let indent = lyrel_document::text::detect_indent("", "rust");
                    created_id = panel.buffers.create(
                        host.clone(),
                        file_a.clone(),
                        None,
                        crate::code_editor::BufferKind::Text,
                        "fn alpha() { foo(1, 2); }\n".to_string(),
                        lyrel_document::text::TextFormat::default(),
                        lyrel_document::text::EditorConfig::default(),
                        indent,
                        None,
                        window,
                        cx,
                        |p: &mut crate::code_editor::EditorPanelState| &mut p.buffers,
                        |_, _, _| {},
                    );
                    panel.lsp_sync_buffers(cx);
                    panel
                });
                (panel, created_id)
            })
            .unwrap();
        let mut code = crate::code_editor::DocumentBufferGroup::new();
        code.files.push(buf_id);
        (win, panel, code, buf_id)
    };

    let (win1, panel1, code1, buf1) = make_panel(cx);
    let (win2, panel2, _code2, buf2) = make_panel(cx);

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            document_symbol_provider: Some(OneOf::Left(true)),
            signature_help_provider: Some(lsp_types::SignatureHelpOptions {
                trigger_characters: Some(vec!["(".into(), ",".into()]),
                ..Default::default()
            }),
            definition_provider: Some(OneOf::Left(true)),
            references_provider: Some(OneOf::Left(true)),
            workspace_symbol_provider: Some(OneOf::Left(true)),
            ..Default::default()
        },
    );

    // 1. Outline (`textDocument/documentSymbol`) cancellation on supersede.
    let sym1 = wait_for_method(cx, &mut srv, "textDocument/documentSymbol");
    let sym1_id = sym1["id"].clone();
    cx.update(|cx| {
        LspStore::update(cx, |store, cx| {
            store.refresh_symbols(&DocKey::new(HostId::LOCAL, file_a.clone()), cx);
        });
    });
    let sym2 = wait_for_cancel_and_next(cx, &mut srv, &sym1_id, "textDocument/documentSymbol");
    srv.respond_ok(sym2["id"].clone(), json!([]));

    // 2. Signature help cancellation on supersede.
    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            let f = editor.lsp_file(buf1).unwrap();
            f.input.update(cx, |state, cx| {
                let off = "fn alpha() { foo(".len();
                state.set_cursor_position(
                    gpui_kit::component::input::Position::new(0, off as u32),
                    window,
                    cx,
                );
            });
            editor.lsp_signature_help_after_edit(&f, cx);
        });
    })
    .unwrap();
    let sig1 = wait_for_method(cx, &mut srv, "textDocument/signatureHelp");
    let sig1_id = sig1["id"].clone();
    win1.update(cx, |_, _window, cx| {
        panel1.update(cx, |editor, cx| {
            let f = editor.lsp_file(buf1).unwrap();
            editor.lsp_signature_help_after_edit(&f, cx);
        });
    })
    .unwrap();
    let sig2 = wait_for_cancel_and_next(cx, &mut srv, &sig1_id, "textDocument/signatureHelp");
    srv.respond_ok(sig2["id"].clone(), Value::Null);

    // 3. Go to definition cancellation on supersede.
    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            editor.lsp_go_to_definition(&code1, window, cx);
        });
    })
    .unwrap();
    let def1 = wait_for_method(cx, &mut srv, "textDocument/definition");
    let def1_id = def1["id"].clone();
    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            editor.lsp_go_to_definition(&code1, window, cx);
        });
    })
    .unwrap();
    let def2 = wait_for_cancel_and_next(cx, &mut srv, &def1_id, "textDocument/definition");
    srv.respond_ok(def2["id"].clone(), json!([]));

    // 4. Find references cancellation on supersede.
    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            editor.lsp_find_references(&code1, window, cx);
        });
    })
    .unwrap();
    let ref1 = wait_for_method(cx, &mut srv, "textDocument/references");
    let ref1_id = ref1["id"].clone();
    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            editor.lsp_find_references(&code1, window, cx);
        });
    })
    .unwrap();
    let ref2 = wait_for_cancel_and_next(cx, &mut srv, &ref1_id, "textDocument/references");
    srv.respond_ok(ref2["id"].clone(), json!([]));

    // 5. Workspace symbol cancellation within ONE panel on supersede.
    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            editor.lsp_workspace_query(&file_a, buf1, "first".into(), window, cx);
        });
    })
    .unwrap();
    let ws1 = wait_for_method(cx, &mut srv, "workspace/symbol");
    let ws1_id = ws1["id"].clone();
    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            editor.lsp_workspace_query(&file_a, buf1, "second".into(), window, cx);
        });
    })
    .unwrap();
    let ws2 = wait_for_cancel_and_next(cx, &mut srv, &ws1_id, "workspace/symbol");
    let ws2_id = ws2["id"].clone();
    srv.respond_ok(ws2_id.clone(), json!([]));
    // Drain step 5's completion before starting step 6.
    for _ in 0..5 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    while srv.try_next().is_some() {}

    // 6. Concurrent workspace-symbol queries across TWO windows do NOT cancel each other.
    let hits1: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let hits2: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let _sub1 = {
        let hits1 = hits1.clone();
        cx.update(|cx| {
            cx.subscribe(
                &panel1,
                move |_, ev: &crate::code_editor::EditorPanelEvent, _| {
                    if let crate::code_editor::EditorPanelEvent::ShowWorkspaceSymbols {
                        hits, ..
                    } = ev
                    {
                        *hits1.lock().unwrap() = hits.iter().map(|(_, s)| s.name.clone()).collect();
                    }
                },
            )
        })
    };
    let _sub2 = {
        let hits2 = hits2.clone();
        cx.update(|cx| {
            cx.subscribe(
                &panel2,
                move |_, ev: &crate::code_editor::EditorPanelEvent, _| {
                    if let crate::code_editor::EditorPanelEvent::ShowWorkspaceSymbols {
                        hits, ..
                    } = ev
                    {
                        *hits2.lock().unwrap() = hits.iter().map(|(_, s)| s.name.clone()).collect();
                    }
                },
            )
        })
    };

    win1.update(cx, |_, window, cx| {
        panel1.update(cx, |editor, cx| {
            editor.lsp_workspace_query(&file_a, buf1, "win_one".into(), window, cx);
        });
    })
    .unwrap();
    win2.update(cx, |_, window, cx| {
        panel2.update(cx, |editor, cx| {
            editor.lsp_workspace_query(&file_a, buf2, "win_two".into(), window, cx);
        });
    })
    .unwrap();

    let mut received_queries: HashMap<String, Value> = HashMap::new();
    let mut cancelled_ids: Vec<Value> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while received_queries.len() < 2 {
        cx.run_until_parked();
        while let Some(msg) = srv.try_next() {
            if msg["method"] == "$/cancelRequest" {
                cancelled_ids.push(msg["params"]["id"].clone());
            } else if msg["method"] == "workspace/symbol" {
                let q = msg["params"]["query"].as_str().unwrap().to_owned();
                received_queries.insert(q, msg["id"].clone());
            }
        }
        assert!(std::time::Instant::now() < deadline);
        cx.executor().advance_clock(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !cancelled_ids.contains(&received_queries["win_one"])
            && !cancelled_ids.contains(&received_queries["win_two"]),
        "concurrent workspace/symbol queries in two windows must not cancel each other: cancelled={cancelled_ids:?}"
    );

    let other_uri = path_to_uri(&file_b).unwrap();
    let sym_json = |name: &str| {
        json!([{
            "name": name,
            "kind": 12,
            "location": {
                "uri": other_uri.as_str(),
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 4 } }
            }
        }])
    };
    srv.respond_ok(received_queries["win_one"].clone(), sym_json("sym_for_one"));
    srv.respond_ok(received_queries["win_two"].clone(), sym_json("sym_for_two"));

    pump_until(cx, |_| {
        !hits1.lock().unwrap().is_empty() && !hits2.lock().unwrap().is_empty()
    });
    assert_eq!(*hits1.lock().unwrap(), vec!["sym_for_one"]);
    assert_eq!(*hits2.lock().unwrap(), vec!["sym_for_two"]);
}

#[gpui_kit::test]
fn watched_file_events_forward_create_change_delete_and_branch_switch_while_filtering_noise(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("watch_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (_w, _i, _p, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", "fn main() {}\n");
    cx.update(|cx| LspStore::sync_window(EntityId::from(46202u64), vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    let init = srv.handshake(cx, ServerCapabilities::default());
    assert_eq!(
        init["params"]["capabilities"]["workspace"]["didChangeWatchedFiles"]["dynamicRegistration"],
        json!(true),
        "initialize must advertise workspace.didChangeWatchedFiles.dynamicRegistration"
    );
    wait_for_method(cx, &mut srv, "textDocument/didOpen");

    // Forward external create, modify, delete, branch switch (.git/HEAD), and noisy .git/objects.
    let created = root.join("src").join("new_mod.rs");
    let modified = root.join("Cargo.toml");
    let deleted = root.join("src").join("old_mod.rs");
    let git_head = root.join(".git").join("HEAD");
    let git_noise = root.join(".git").join("objects").join("ab").join("cdef");
    cx.update(|cx| {
        LspStore::notify_watched_files(
            HostId::LOCAL,
            vec![
                WatchedFileEvent {
                    path: created.clone(),
                    kind: WatchedFileChangeKind::Created,
                },
                WatchedFileEvent {
                    path: modified.clone(),
                    kind: WatchedFileChangeKind::Changed,
                },
                WatchedFileEvent {
                    path: deleted.clone(),
                    kind: WatchedFileChangeKind::Deleted,
                },
                WatchedFileEvent {
                    path: git_head.clone(),
                    kind: WatchedFileChangeKind::Changed,
                },
                WatchedFileEvent {
                    path: git_noise.clone(),
                    kind: WatchedFileChangeKind::Created,
                },
            ],
            cx,
        );
    });

    let notif = wait_for_method(cx, &mut srv, "workspace/didChangeWatchedFiles");
    let changes = notif["params"]["changes"].as_array().unwrap();
    assert_eq!(
        changes.len(),
        4,
        "noisy .git/objects must be filtered out: {notif}"
    );
    let by_uri: HashMap<String, i64> = changes
        .iter()
        .map(|c| {
            (
                c["uri"].as_str().unwrap().to_owned(),
                c["type"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        by_uri.get(path_to_uri(&created).unwrap().as_str()),
        Some(&1)
    );
    assert_eq!(
        by_uri.get(path_to_uri(&modified).unwrap().as_str()),
        Some(&2)
    );
    assert_eq!(
        by_uri.get(path_to_uri(&deleted).unwrap().as_str()),
        Some(&3)
    );
    assert_eq!(
        by_uri.get(path_to_uri(&git_head).unwrap().as_str()),
        Some(&2)
    );
    assert!(!by_uri.contains_key(path_to_uri(&git_noise).unwrap().as_str()));
}

#[gpui_kit::test]
fn multi_window_document_sharing_broadcasts_diagnostics_promotes_writer_and_warns_on_divergence(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("multiwin_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"mw\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    let baseline = "fn shared() {}\n";
    std::fs::write(&file, baseline).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (w1, input1, _p1, buf1) = make_buffer(cx, host.clone(), file.clone(), "rust", baseline);
    let (w2, input2, _p2, buf2) = make_buffer(cx, host.clone(), file.clone(), "rust", baseline);
    let buf1_id = buf1.id;
    let buf2_id = buf2.id;
    let app1 = EntityId::from(46211u64);
    let app2 = EntityId::from(46212u64);

    // Open the same file in both windows.
    cx.update(|cx| {
        LspStore::sync_window(app1, vec![buf1], cx);
        LspStore::sync_window(app2, vec![buf2], cx);
    });

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            hover_provider: Some(lsp_types::HoverProviderCapability::Simple(true)),
            definition_provider: Some(OneOf::Left(true)),
            ..Default::default()
        },
    );
    wait_for_method(cx, &mut srv, "textDocument/didOpen");

    // 1. Diagnostics broadcast to BOTH windows.
    let file_uri = path_to_uri(&file).unwrap();
    srv.notify(
        "textDocument/publishDiagnostics",
        json!({
            "uri": file_uri.as_str(),
            "diagnostics": [{
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 2 } },
                "severity": 1,
                "message": "shared error"
            }]
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            let c1 = input1.read(cx).diagnostics().map(|d| d.len()).unwrap_or(0);
            let c2 = input2.read(cx).diagnostics().map(|d| d.len()).unwrap_or(0);
            c1 == 1 && c2 == 1
        })
    });

    // 2. Read queries (hover, definition) succeed for BOTH windows.
    cx.update(|cx| {
        assert!(
            LspStore::context_for_capability(
                HostId::LOCAL,
                &file,
                buf1_id,
                LspCapability::Hover,
                Freshen::Skip,
                None,
                cx,
            )
            .is_some()
        );
        assert!(
            LspStore::context_for_capability(
                HostId::LOCAL,
                &file,
                buf2_id,
                LspCapability::Definition,
                Freshen::Skip,
                None,
                cx,
            )
            .is_some()
        );
        assert!(!LspStore::has_multi_window_conflict(
            HostId::LOCAL,
            &file,
            cx
        ));
    });

    // 3. Editing in Window 2 promotes Window 2 to writer and syncs cleanly without conflict.
    w2.update(cx, |_, window, cx| {
        input2.update(cx, |state, cx| {
            state.set_value("fn edited_in_w2() {}\n", window, cx);
        });
    })
    .unwrap();
    cx.update(|cx| LspStore::edited(buf2_id, HostId::LOCAL, &file, cx));

    let change_w2 = wait_for_method(cx, &mut srv, "textDocument/didChange");
    assert_eq!(
        change_w2["params"]["contentChanges"][0]["text"],
        "fn edited_in_w2() {}\n"
    );
    cx.update(|cx| {
        assert!(
            !LspStore::has_multi_window_conflict(HostId::LOCAL, &file, cx),
            "only Window 2 has unsaved edits; no divergence yet"
        );
    });

    // 4. Simultaneously editing Window 1 with diverging unsaved text surfaces conflict indicator.
    w1.update(cx, |_, window, cx| {
        input1.update(cx, |state, cx| {
            state.set_value("fn edited_in_w1() {}\n", window, cx);
        });
    })
    .unwrap();
    cx.update(|cx| LspStore::edited(buf1_id, HostId::LOCAL, &file, cx));

    cx.update(|cx| {
        assert!(LspStore::has_multi_window_conflict(
            HostId::LOCAL,
            &file,
            cx
        ));
        let snap = LspStore::workspace_snapshot(HostId::LOCAL, &file, "rust", cx).unwrap();
        assert!(snap.multi_window_conflict);
        assert!(
            snap.capsule_label().contains("Diverged"),
            "capsule label should indicate divergence: {}",
            snap.capsule_label()
        );
    });
    let change_w1 = wait_for_method(cx, &mut srv, "textDocument/didChange");
    assert_eq!(
        change_w1["params"]["contentChanges"][0]["text"],
        "fn edited_in_w1() {}\n"
    );

    // 5. Reverting Window 2 back to baseline clears the conflict indicator.
    w2.update(cx, |_, window, cx| {
        input2.update(cx, |state, cx| {
            state.set_value(baseline, window, cx);
        });
    })
    .unwrap();
    cx.update(|cx| LspStore::edited(buf2_id, HostId::LOCAL, &file, cx));
    cx.update(|cx| {
        assert!(!LspStore::has_multi_window_conflict(
            HostId::LOCAL,
            &file,
            cx
        ));
    });
}

fn init_review_test_env(
    cx: &mut TestAppContext,
    configure: impl FnOnce(&mut lyrel_ui_base::config::Config),
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        configure(&mut cfg);
        cx.set_global(cfg);
    });
}

#[gpui_kit::test]
fn remote_initialize_sends_null_process_id_and_local_sends_numeric_pid(cx: &mut TestAppContext) {
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.lsp_remote_mode = LspActivationMode::Auto;
    });

    // Local workspace
    let local_dir = canonical_tempdir();
    let local_root = local_dir.path().to_path_buf();
    std::fs::write(local_root.join("Cargo.toml"), "[package]\nname = \"l\"\n").unwrap();
    let local_file = local_root.join("main.rs");
    std::fs::write(&local_file, "fn main() {}\n").unwrap();
    let local_host = FileHost::new(HostId::LOCAL);
    local_host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let local_spawned = install_spawner(&local_host);

    // Simulated remote workspace (HostId(42))
    let remote_backing = canonical_tempdir();
    std::fs::create_dir_all(remote_backing.path().join("repo/src")).unwrap();
    std::fs::write(
        remote_backing.path().join("repo/Cargo.toml"),
        "[package]\nname = \"r\"\n",
    )
    .unwrap();
    std::fs::write(
        remote_backing.path().join("repo/src/lib.rs"),
        "fn remote() {}\n",
    )
    .unwrap();
    let remote_host = FileHost::mapped(HostId(42), remote_backing.path());
    remote_host.register_executable("rust-analyzer", "/remote/bin/rust-analyzer");
    let remote_spawned = install_spawner(&remote_host);
    let remote_file = PathBuf::from("/repo/src/lib.rs");

    let (_w1, _i1, _p1, local_buf) = make_buffer(
        cx,
        local_host.clone(),
        local_file.clone(),
        "rust",
        "fn main() {}\n",
    );
    let (_w2, _i2, _p2, remote_buf) = make_buffer(
        cx,
        remote_host.clone(),
        remote_file.clone(),
        "rust",
        "fn remote() {}\n",
    );

    let app_id = EntityId::from(901u64);
    cx.update(|cx| {
        LspStore::sync_window(app_id, vec![local_buf, remote_buf], cx);
    });

    pump_until(cx, |_| {
        local_spawned.lock().unwrap().len() == 1 && remote_spawned.lock().unwrap().len() == 1
    });

    let (_, mut local_srv) = local_spawned.lock().unwrap().remove(0);
    let local_init = local_srv.next(cx);
    assert_eq!(local_init["method"], "initialize");
    assert_eq!(
        local_init["params"]["processId"],
        json!(std::process::id()),
        "local initialize must send the client's numeric PID"
    );

    let (_, mut remote_srv) = remote_spawned.lock().unwrap().remove(0);
    let remote_init = remote_srv.next(cx);
    assert_eq!(remote_init["method"], "initialize");
    assert!(
        remote_init["params"]["processId"].is_null(),
        "remote initialize must send processId: null, got: {}",
        remote_init["params"]["processId"]
    );
}

#[gpui_kit::test]
fn live_lsp_languages_config_change_reconciles_open_document(cx: &mut TestAppContext) {
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Auto;
    });

    let dir = canonical_tempdir();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
    let file = root.join("app.py");
    std::fs::write(&file, "x=1\n").unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("pyright-langserver", "/usr/bin/pyright-langserver");
    host.register_executable("ruff", "/usr/bin/ruff");
    let spawned = install_spawner(&host);

    let (_w, _input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "python", "x=1\n");
    let buf_id = buf.id;
    let app_id = EntityId::from(902u64);
    cx.update(|cx| {
        LspStore::sync_window(app_id, vec![buf], cx);
    });

    // Initially only pyright is configured for python.
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (spec1, mut pyright_srv) = spawned.lock().unwrap().remove(0);
    assert!(spec1.program.contains("pyright"));
    pyright_srv.handshake(
        cx,
        ServerCapabilities {
            document_formatting_provider: Some(lsp_types::OneOf::Left(true)),
            ..Default::default()
        },
    );
    let _ = wait_for_method(cx, &mut pyright_srv, "textDocument/didOpen");
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::context_for_capability(
                HostId::LOCAL,
                &file,
                buf_id,
                LspCapability::Formatting,
                Freshen::Skip,
                None,
                cx,
            )
            .is_some_and(|ctx| ctx.server_id == "pyright")
        })
    });

    // Live config update: add `ruff` as additional server and explicit formatter.
    cx.update(|cx| {
        cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
            cfg.lsp_languages.insert(
                "python".to_owned(),
                lyrel_foundation::core::lsp::LspLanguageConfig {
                    primary: Some("pyright".to_owned()),
                    additional: vec!["ruff".to_owned()],
                    formatter: Some("ruff".to_owned()),
                },
            );
        });
    });

    // `ruff` should spawn live and receive `didOpen` for the already-open file.
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (spec2, mut ruff_srv) = spawned.lock().unwrap().remove(0);
    assert!(spec2.program.contains("ruff"));
    ruff_srv.handshake(
        cx,
        ServerCapabilities {
            document_formatting_provider: Some(lsp_types::OneOf::Left(true)),
            ..Default::default()
        },
    );
    let _ = wait_for_method(cx, &mut ruff_srv, "textDocument/didOpen");

    // Formatting capability now routes to `ruff` live.
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::context_for_capability(
                HostId::LOCAL,
                &file,
                buf_id,
                LspCapability::Formatting,
                Freshen::Skip,
                None,
                cx,
            )
            .is_some_and(|ctx| ctx.server_id == "ruff")
        })
    });

    // Live config update: remove `ruff` from `lsp_languages`.
    cx.update(|cx| {
        cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
            cfg.lsp_languages.remove("python");
        });
    });
    let _ = wait_for_method(cx, &mut ruff_srv, "textDocument/didClose");
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::context_for_capability(
                HostId::LOCAL,
                &file,
                buf_id,
                LspCapability::Formatting,
                Freshen::Skip,
                None,
                cx,
            )
            .is_some_and(|ctx| ctx.server_id == "pyright")
        })
    });
}

#[gpui_kit::test]
fn rapid_document_highlight_supersession_sends_cancel_request(cx: &mut TestAppContext) {
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Auto;
    });

    let dir = canonical_tempdir();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"hl\"\n").unwrap();
    let file = root.join("main.rs");
    let source = "let foo = 1;\nlet bar = foo + 1;\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (window, input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", source);
    let app_id = EntityId::from(903u64);
    cx.update(|cx| {
        LspStore::sync_window(app_id, vec![buf], cx);
    });

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            document_highlight_provider: Some(lsp_types::OneOf::Left(true)),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // Move cursor to `foo` and let debounce fire so request #1 is in flight (unanswered).
    window
        .update(cx, |_, window, cx| {
            input.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(0, 4), window, cx);
            });
        })
        .unwrap();
    cx.executor()
        .advance_clock(HIGHLIGHT_DEBOUNCE + Duration::from_millis(20));

    let req1 = wait_for_method(cx, &mut srv, "textDocument/documentHighlight");
    let req1_id = req1["id"].clone();

    // Immediately move cursor to `bar` before request #1 is answered -> drops task #1 -> $/cancelRequest.
    window
        .update(cx, |_, window, cx| {
            input.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(1, 4), window, cx);
            });
        })
        .unwrap();

    let cancel = wait_for_method(cx, &mut srv, "$/cancelRequest");
    assert_eq!(
        cancel["params"]["id"], req1_id,
        "superseding documentHighlight must cancel the previous in-flight request"
    );
}

#[gpui_kit::test]
fn structured_views_attach_to_lsp_on_open_and_preserve_lossless_save(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("structured_proj");
    std::fs::create_dir_all(&root).unwrap();
    let jsonc_bytes = b"\xef\xbb\xbf{\r\n  // keep comment\r\n  \"a\": 1,\n  \"b\": {\r\n    \"c\": 2\r\n  }\r\n}\n";
    let jsonc_path = root.join("config.jsonc");
    std::fs::write(&jsonc_path, jsonc_bytes).unwrap();

    let yaml_bytes = b"\xef\xbb\xbfname: alpha\r\nnested:\n  count: 1\r\n";
    let yaml_path = root.join("config.yaml");
    std::fs::write(&yaml_path, yaml_bytes).unwrap();

    let toml_bytes = b"\xef\xbb\xbf[pkg]\r\nname = \"lyrel\"\nversion = \"1\"\r\n";
    let toml_path = root.join("config.toml");
    std::fs::write(&toml_path, toml_bytes).unwrap();

    let xml_bytes = b"\xef\xbb\xbf<?xml version=\"1.0\"?>\r\n<root>\n  <item>1</item>\r\n</root>\n";
    let xml_path = root.join("config.xml");
    std::fs::write(&xml_path, xml_bytes).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable(
        "vscode-json-language-server",
        "/bin/vscode-json-language-server",
    );
    let spawned = install_spawner(&host);

    let win = cx.add_window(|_, _| EmptyView);
    let (panel, json_id, yaml_id, toml_id, xml_id) = win
        .update(cx, |_, window, cx| {
            let mut ids = Vec::new();
            let panel = cx.new(|cx| {
                let mut panel = crate::code_editor::EditorPanelState::new(window, cx);
                for (path, bytes, lang) in [
                    (&jsonc_path, jsonc_bytes.as_slice(), "jsonc"),
                    (&yaml_path, yaml_bytes.as_slice(), "yaml"),
                    (&toml_path, toml_bytes.as_slice(), "toml"),
                    (&xml_path, xml_bytes.as_slice(), "xml"),
                ] {
                    let decoded = lyrel_document::text::decode_source(bytes).unwrap().unwrap();
                    let indent = lyrel_document::text::detect_indent(&decoded.text, lang);
                    let id = panel.buffers.create(
                        host.clone(),
                        path.clone(),
                        None,
                        crate::code_editor::BufferKind::Text,
                        decoded.text,
                        decoded.format,
                        lyrel_document::text::EditorConfig::default(),
                        indent,
                        None,
                        window,
                        cx,
                        |p: &mut crate::code_editor::EditorPanelState| &mut p.buffers,
                        |_, _, _| {},
                    );
                    ids.push(id);
                }
                panel.lsp_sync_buffers(cx);
                panel
            });
            (panel, ids[0], ids[1], ids[2], ids[3])
        })
        .unwrap();

    // 1. All four structured views open in Structure mode and expose lsp_file immediately.
    win.update(cx, |_, _window, cx| {
        let p = panel.read(cx);
        let jf = p.buffers.get(json_id).unwrap();
        assert_eq!(
            jf.input.json().unwrap().read(cx).mode(),
            crate::code_editor::json_document::JsonMode::Structure
        );
        assert!(p.lsp_file(json_id).is_some());
        assert!(p.lsp_file(yaml_id).is_some());
        assert!(p.lsp_file(toml_id).is_some());
        assert!(p.lsp_file(xml_id).is_some());

        // Untouched lossless encoding preserves BOM and mixed CRLF/LF for all 4.
        for (id, expected) in [
            (json_id, jsonc_bytes.as_slice()),
            (yaml_id, yaml_bytes.as_slice()),
            (toml_id, toml_bytes.as_slice()),
            (xml_id, xml_bytes.as_slice()),
        ] {
            let file = p.buffers.get(id).unwrap();
            let encoded = file.input.structured_encode(cx).unwrap().unwrap();
            assert_eq!(encoded, expected);
        }
    })
    .unwrap();

    // 2. LSP server attaches immediately on open (while still in Structure mode) and
    //    diagnostics stay live in both Structure and Source modes.
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(cx, ServerCapabilities::default());
    let did_open = wait_for_method(cx, &mut srv, "textDocument/didOpen");
    let opened_uri = did_open["params"]["textDocument"]["uri"]
        .as_str()
        .unwrap()
        .to_string();
    srv.notify(
        "textDocument/publishDiagnostics",
        json!({
            "uri": opened_uri,
            "diagnostics": [{
                "range": { "start": { "line": 2, "character": 2 }, "end": { "line": 2, "character": 5 } },
                "severity": 1,
                "message": "duplicate key"
            }]
        }),
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::diagnostics_snapshot(cx)
                .iter()
                .any(|(p, ds)| p == &jsonc_path && ds.len() == 1)
        })
    });

    // 3. Switch JSONC to Source mode: diagnostics remain live.
    win.update(cx, |_, window, cx| {
        let view = panel
            .read(cx)
            .buffers
            .get(json_id)
            .unwrap()
            .input
            .json()
            .unwrap()
            .clone();
        view.update(cx, |view, cx| view.toggle_mode(window, cx));
        assert_eq!(
            view.read(cx).mode(),
            crate::code_editor::json_document::JsonMode::Source
        );
        assert!(
            LspStore::diagnostics_snapshot(cx)
                .iter()
                .any(|(p, ds)| p == &jsonc_path && ds.len() == 1)
        );
    })
    .unwrap();

    // 4. Verify hybrid highlighter factory supports all structured languages.
    let factory = crate::highlighter::hybrid_highlighter_factory();
    for lang in ["json", "jsonc", "jsonl", "yaml", "toml", "xml"] {
        assert!(
            factory(lang).is_some(),
            "hybrid highlighter must support structured language `{lang}`"
        );
    }
}

#[gpui_kit::test]
fn svg_and_csv_views_attach_to_lsp_on_open_and_preserve_lossless_save(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("svg_csv_proj");
    std::fs::create_dir_all(&root).unwrap();
    let svg_bytes = b"\xef\xbb\xbf<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"30\">\r\n  <rect width=\"40\" height=\"30\"/>\n</svg>\n";
    let svg_path = root.join("icon.svg");
    std::fs::write(&svg_path, svg_bytes).unwrap();

    let csv_bytes = b"\xef\xbb\xbfa,b\r\n1,2\n3,4\r\n";
    let csv_path = root.join("data.csv");
    std::fs::write(&csv_path, csv_bytes).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    let win = cx.add_window(|_, _| EmptyView);
    let (panel, svg_id, csv_id) = win
        .update(cx, |_, window, cx| {
            let mut ids = Vec::new();
            let panel = cx.new(|cx| {
                let mut panel = crate::code_editor::EditorPanelState::new(window, cx);
                for (path, bytes, lang) in [
                    (&svg_path, svg_bytes.as_slice(), "svg"),
                    (&csv_path, csv_bytes.as_slice(), "csv"),
                ] {
                    let decoded = lyrel_document::text::decode_source(bytes).unwrap().unwrap();
                    let indent = lyrel_document::text::detect_indent(&decoded.text, lang);
                    let id = panel.buffers.create(
                        host.clone(),
                        path.clone(),
                        None,
                        crate::code_editor::BufferKind::Text,
                        decoded.text,
                        decoded.format,
                        lyrel_document::text::EditorConfig::default(),
                        indent,
                        None,
                        window,
                        cx,
                        |p: &mut crate::code_editor::EditorPanelState| &mut p.buffers,
                        |_, _, _| {},
                    );
                    ids.push(id);
                }
                panel.lsp_sync_buffers(cx);
                panel
            });
            (panel, ids[0], ids[1])
        })
        .unwrap();

    // 1. Existing default opening modes are preserved, and both expose lsp_file & code_editor immediately.
    win.update(cx, |_, window, cx| {
        let p = panel.read(cx);
        let sf = p.buffers.get(svg_id).unwrap();
        assert_eq!(
            sf.input.svg().unwrap().read(cx).mode(),
            crate::code_editor::svg_document::SvgMode::Source
        );
        assert!(sf.input.source_document(cx).is_none());
        assert!(sf.input.code_editor(cx).is_some());
        assert!(p.lsp_file(svg_id).is_some());

        let cf = p.buffers.get(csv_id).unwrap();
        assert_eq!(
            cf.input.csv().unwrap().read(cx).mode(),
            crate::code_editor::csv_document::CsvMode::Table
        );
        assert!(cf.input.source_document(cx).is_none());
        assert!(cf.input.code_editor(cx).is_some());
        assert!(p.lsp_file(csv_id).is_some());

        // 2. Untouched lossless encoding preserves BOM and mixed CRLF/LF for both.
        assert_eq!(
            sf.input.structured_encode(cx).unwrap().unwrap(),
            svg_bytes.as_slice()
        );
        assert_eq!(
            cf.input.structured_encode(cx).unwrap().unwrap(),
            csv_bytes.as_slice()
        );

        // 3. Mode toggling works for both SVG (Source -> Preview) and CSV (Table -> Source).
        let svg_view = sf.input.svg().unwrap().clone();
        let csv_view = cf.input.csv().unwrap().clone();
        svg_view.update(cx, |view, cx| view.toggle_mode(window, cx));
        assert_eq!(
            svg_view.read(cx).mode(),
            crate::code_editor::svg_document::SvgMode::Preview
        );

        csv_view.update(cx, |view, cx| view.toggle_mode(window, cx));
        assert_eq!(
            csv_view.read(cx).mode(),
            crate::code_editor::csv_document::CsvMode::Source
        );
    })
    .unwrap();

    // 4. Verify hybrid highlighter factory supports SVG and CSV.
    let factory = crate::highlighter::hybrid_highlighter_factory();
    for lang in ["svg", "csv"] {
        assert!(
            factory(lang).is_some(),
            "hybrid highlighter must support `{lang}`"
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NavEvent {
    OpenLocationAt {
        path: PathBuf,
        line: u32,
        column: u32,
    },
    ShowLocations {
        heading: L10nKey,
        root: PathBuf,
        locations: Vec<super::Found>,
    },
}

fn open_panel_with_files(
    cx: &mut TestAppContext,
    host: SharedHost,
    roots: Vec<PathBuf>,
    files: Vec<(PathBuf, &str, String)>,
) -> (
    gpui_kit::WindowHandle<EmptyView>,
    Entity<crate::code_editor::EditorPanelState>,
    crate::code_editor::DocumentBufferGroup,
    Vec<BufferId>,
    Arc<Mutex<Vec<NavEvent>>>,
) {
    let win = cx.add_window(|_, _| EmptyView);
    let events: Arc<Mutex<Vec<NavEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sub = Arc::clone(&events);
    let (panel, ids) = win
        .update(cx, |_, window, cx| {
            let mut ids = Vec::new();
            let panel = cx.new(|cx| {
                let mut panel = crate::code_editor::EditorPanelState::new(window, cx);
                for (path, lang, content) in files {
                    let indent = lyrel_document::text::detect_indent(&content, lang);
                    let id = panel.buffers.create(
                        host.clone(),
                        path,
                        None,
                        crate::code_editor::BufferKind::Text,
                        content,
                        lyrel_document::text::TextFormat::default(),
                        lyrel_document::text::EditorConfig::default(),
                        indent,
                        None,
                        window,
                        cx,
                        |p: &mut crate::code_editor::EditorPanelState| &mut p.buffers,
                        |_, _, _| {},
                    );
                    ids.push(id);
                }
                panel.lsp_sync_buffers(cx);
                panel
            });
            cx.subscribe(
                &panel,
                move |_, _, event: &crate::code_editor::EditorPanelEvent, _| match event {
                    crate::code_editor::EditorPanelEvent::OpenLocationAt {
                        path,
                        line,
                        column,
                        ..
                    } => {
                        events_sub.lock().unwrap().push(NavEvent::OpenLocationAt {
                            path: path.clone(),
                            line: *line,
                            column: *column,
                        });
                    }
                    crate::code_editor::EditorPanelEvent::ShowLocations {
                        heading,
                        root,
                        locations,
                    } => {
                        events_sub.lock().unwrap().push(NavEvent::ShowLocations {
                            heading: *heading,
                            root: root.clone(),
                            locations: locations.clone(),
                        });
                    }
                    _ => {}
                },
            )
            .detach();
            (panel, ids)
        })
        .unwrap();
    let mut code = crate::code_editor::DocumentBufferGroup::new();
    code.files = ids.clone();
    code.roots = roots;
    (win, panel, code, ids, events)
}

fn set_panel_cursor(
    cx: &mut TestAppContext,
    win: gpui_kit::WindowHandle<EmptyView>,
    panel: &Entity<crate::code_editor::EditorPanelState>,
    buf_id: BufferId,
    pos: Position,
) {
    win.update(cx, |_, window, cx| {
        let input = panel.read(cx).lsp_file(buf_id).unwrap().input;
        input.update(cx, |state, cx| {
            state.set_cursor_position(pos, window, cx);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn default_local_auto_starts_lsp_quietly_while_remote_stays_on_demand(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let _lock = lyrel_ui_base::config::Config::lock_config_file();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let cfg = lyrel_ui_base::config::Config::default();
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::OnDemand);
        cfg.save();
        cx.set_global(cfg);
    });

    // 1. Local workspace with missing binary stays quiet in Auto mode and
    //    serves Instant Navigation immediately on F12.
    let local_dir = canonical_tempdir();
    let local_root = local_dir.path().join("local_missing");
    std::fs::create_dir_all(local_root.join("src")).unwrap();
    std::fs::write(local_root.join("Cargo.toml"), "[package]\nname = \"lm\"\n").unwrap();
    let local_main = local_root.join("src").join("main.rs");
    let local_util = local_root.join("src").join("util.rs");
    let main_src = "fn main() { helper_fn(); }\n";
    let util_src = "pub fn helper_fn() {}\n";
    std::fs::write(&local_main, main_src).unwrap();
    std::fs::write(&local_util, util_src).unwrap();

    let local_host = FileHost::new(HostId::LOCAL);
    let (win, panel, code, ids, events) = open_panel_with_files(
        cx,
        local_host.clone(),
        vec![local_root.clone()],
        vec![(local_main.clone(), "rust", main_src.to_string())],
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &local_main, "rust", cx).is_some_and(|s| {
                s.active
                    && s.servers
                        .iter()
                        .any(|e| e.state == ServerEntryState::Missing)
            })
        })
    });
    assert_eq!(local_host.stdio_spawns.load(Ordering::SeqCst), 0);

    // Cursor on `helper_fn` -> Instant Navigation jumps to util.rs:1:8.
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(0, 14));
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 1, column: 8 }
                if path == &local_util
        ),
        "expected Instant Navigation jump to util.rs:1:8, got {ev:?}"
    );

    // 2. Remote workspace stays OnDemand by default (zero spawns). Pressing F12
    //    both serves Instant Navigation immediately AND triggers parallel opt-in.
    let remote_dir = canonical_tempdir();
    let remote_backing = remote_dir.path().to_path_buf();
    std::fs::create_dir_all(remote_backing.join("repo").join("src")).unwrap();
    std::fs::write(
        remote_backing.join("repo").join("Cargo.toml"),
        "[package]\nname = \"rm\"\n",
    )
    .unwrap();
    let remote_main_disk = remote_backing.join("repo").join("src").join("main.rs");
    let remote_def_disk = remote_backing.join("repo").join("src").join("defs.rs");
    let r_main_src = "fn main() { remote_target(); }\n";
    let r_def_src = "pub fn remote_target() {}\n";
    std::fs::write(&remote_main_disk, r_main_src).unwrap();
    std::fs::write(&remote_def_disk, r_def_src).unwrap();

    let remote_id = HostId::from_connection_key("ssh://remote-486");
    let remote_host = FileHost::mapped(remote_id, &remote_backing);
    remote_host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let remote_spawned = install_spawner(&remote_host);

    let r_root = PathBuf::from("/repo");
    let r_main = PathBuf::from("/repo/src/main.rs");
    let r_defs = PathBuf::from("/repo/src/defs.rs");

    let (r_win, r_panel, r_code, r_ids, r_events) = open_panel_with_files(
        cx,
        remote_host.clone(),
        vec![r_root.clone()],
        vec![(r_main.clone(), "rust", r_main_src.to_string())],
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(remote_id, &r_main, "rust", cx)
                .is_some_and(|s| s.workspace_root == r_root && !s.active)
        })
    });
    assert_eq!(
        remote_host.stdio_spawns.load(Ordering::SeqCst),
        0,
        "remote workspace must default to OnDemand with zero spawns"
    );

    // Press F12 on `remote_target`: Instant Navigation resolves it via mapped
    // Host::search_content AND parallel opt-in starts rust-analyzer.
    set_panel_cursor(cx, r_win, &r_panel, r_ids[0], Position::new(0, 14));
    r_win
        .update(cx, |_, window, cx| {
            r_panel.update(cx, |p, cx| p.lsp_go_to_definition(&r_code, window, cx));
        })
        .unwrap();
    pump_until(cx, |_| {
        !r_events.lock().unwrap().is_empty() && remote_spawned.lock().unwrap().len() == 1
    });
    let r_ev = r_events.lock().unwrap().remove(0);
    assert!(
        matches!(
            r_ev,
            NavEvent::OpenLocationAt { ref path, line: 1, column: 8 }
                if path == &r_defs
        ),
        "expected remote Instant Navigation jump to /repo/src/defs.rs:1:8, got {r_ev:?}"
    );
}

#[gpui_kit::test]
fn instant_nav_fallback_during_starting_and_indexing_then_authoritative_lsp_handoff(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Auto;
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("handoff_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"ho\"\n").unwrap();
    let file_main = root.join("src").join("main.rs");
    let file_instant = root.join("src").join("instant.rs");
    let file_semantic = root.join("src").join("semantic.rs");
    let main_src = "fn main() { compute(); }\n";
    let instant_src = "pub fn compute() {}\n";
    let semantic_src = "// authoritative target\npub fn real_compute() {}\n";
    std::fs::write(&file_main, main_src).unwrap();
    std::fs::write(&file_instant, instant_src).unwrap();
    std::fs::write(&file_semantic, semantic_src).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (win, panel, code, ids, events) = open_panel_with_files(
        cx,
        host.clone(),
        vec![root.clone()],
        vec![(file_main.clone(), "rust", main_src.to_string())],
    );

    // Wait for server process spawn, but BEFORE handshake completes (Phase::Starting).
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_, mut srv) = spawned.lock().unwrap().remove(0);

    // 1. Starting phase -> Instant Navigation serves F12 immediately.
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(0, 14));
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 1, column: 8 }
                if path == &file_instant
        ),
        "expected Instant Navigation during Starting, got {ev:?}"
    );

    // Complete handshake with definition_provider enabled.
    srv.handshake(
        cx,
        ServerCapabilities {
            definition_provider: Some(OneOf::Left(true)),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file_main, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // 2. Indexing phase (`$/progress` begin active) -> Instant Navigation still serves F12!
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "method": "$/progress",
        "params": {
            "token": "ra/indexing",
            "value": { "kind": "begin", "title": "Indexing" }
        }
    }));
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file_main, "rust", cx)
                .is_some_and(|s| s.servers.iter().any(|e| e.progress.is_some()))
        })
    });
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 1, column: 8 }
                if path == &file_instant
        ),
        "expected Instant Navigation while LSP is indexing, got {ev:?}"
    );

    // 3. Indexing finishes -> LSP is ready and authoritative!
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "method": "$/progress",
        "params": {
            "token": "ra/indexing",
            "value": { "kind": "end" }
        }
    }));
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file_main, "rust", cx)
                .is_some_and(|s| s.servers.iter().all(|e| e.progress.is_none()))
        })
    });

    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    let req = wait_for_method(cx, &mut srv, "textDocument/definition");
    let sem_uri = path_to_uri(&file_semantic).unwrap();
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": req["id"].clone(),
        "result": {
            "uri": sem_uri.as_str(),
            "range": {
                "start": { "line": 1, "character": 7 },
                "end": { "line": 1, "character": 19 }
            }
        }
    }));
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 2, column: 8 }
                if path == &file_semantic
        ),
        "expected authoritative LSP jump to semantic.rs:2:8, got {ev:?}"
    );

    // 4. Authoritative LSP empty response -> MUST NOT fall back to Instant Navigation!
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    let req_empty = wait_for_method(cx, &mut srv, "textDocument/definition");
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": req_empty["id"].clone(),
        "result": []
    }));
    cx.executor().run_until_parked();
    assert!(
        events.lock().unwrap().is_empty(),
        "empty authoritative LSP response must not fall back to Instant Navigation"
    );
}

#[gpui_kit::test]
fn instant_nav_local_scoping_layered_search_and_truncation_guards(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Off;
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("layered_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let file_main = root.join("src").join("main.rs");
    let file_open = root.join("src").join("open_buf.rs");
    let file_ws1 = root.join("src").join("ws_a.rs");
    let file_ws2 = root.join("src").join("ws_b.rs");
    let file_other_lang = root.join("src").join("other.py");

    let main_src = concat!(
        "fn work(item: i32) {\n",
        "    let local_val = item + 1;\n",
        "    println!(\"{} {}\", item, local_val);\n",
        "    in_open_buf();\n",
        "    in_workspace();\n",
        "    multi_def();\n",
        "}\n",
    );
    // Open buffer has unsaved in-memory definition not yet on disk.
    let open_src = "pub fn in_open_buf() {}\n";
    let ws1_src = concat!(
        "pub fn item() {}\n",
        "pub fn local_val() {}\n",
        "pub fn in_workspace() {}\n",
        "pub fn multi_def() {}\n",
    );
    let ws2_src = "pub fn multi_def() {}\n";
    let py_src = "def in_workspace():\n    pass\n";

    std::fs::write(&file_main, main_src).unwrap();
    std::fs::write(&file_open, "// old disk version\n").unwrap();
    std::fs::write(&file_ws1, ws1_src).unwrap();
    std::fs::write(&file_ws2, ws2_src).unwrap();
    std::fs::write(&file_other_lang, py_src).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    let (win, panel, code, ids, events) = open_panel_with_files(
        cx,
        host.clone(),
        vec![root.clone()],
        vec![
            (file_main.clone(), "rust", main_src.to_string()),
            (file_open.clone(), "rust", open_src.to_string()),
        ],
    );

    // 1. Local variable scoping: `item` (param) and `local_val` (indented let)
    //    stay strictly in `file_main` despite globals with the same name in `ws_a.rs`.
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(2, 23)); // `item`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 1, column: 9 }
                if path == &file_main
        ),
        "parameter `item` must resolve inside current file, got {ev:?}"
    );

    set_panel_cursor(cx, win, &panel, ids[0], Position::new(2, 30)); // `local_val`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 2, column: 9 }
                if path == &file_main
        ),
        "local binding `local_val` must resolve inside current file, got {ev:?}"
    );

    // 2. Tier 2: open buffer (unsaved in-memory definition).
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(3, 6)); // `in_open_buf`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 1, column: 8 }
                if path == &file_open
        ),
        "expected Tier 2 open buffer definition, got {ev:?}"
    );

    // 3. Tier 3: workspace search via Host::search_content, filtering out `other.py`.
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(4, 6)); // `in_workspace`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    assert!(
        matches!(
            ev,
            NavEvent::OpenLocationAt { ref path, line: 3, column: 8 }
                if path == &file_ws1
        ),
        "expected Tier 3 Rust-only definition in ws_a.rs:3:8, got {ev:?}"
    );

    // 4. Multiple definitions -> ShowLocations with Instant Navigation source heading.
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(5, 6)); // `multi_def`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    match ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantDefinitions);
            assert_eq!(locations.len(), 2);
        }
        other => panic!("expected ShowLocations for multi_def, got {other:?}"),
    }

    // 5. Truncation cap -> surfaces SearchHeadingInstantDefinitionsTruncated.
    win.update(cx, |_, _, cx| {
        panel.update(cx, |p, _| {
            p.set_instant_nav_limits(crate::instant_nav::InstantNavLimits {
                max_results: 1,
                ..Default::default()
            });
        });
    })
    .unwrap();
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    match ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantDefinitionsTruncated);
            assert_eq!(locations.len(), 1);
        }
        other => panic!("expected truncated ShowLocations, got {other:?}"),
    }

    // 6. Zero timeout guard -> stops cleanly without hanging and surfaces truncation.
    win.update(cx, |_, _, cx| {
        panel.update(cx, |p, _| {
            p.set_instant_nav_limits(crate::instant_nav::InstantNavLimits {
                timeout: Duration::ZERO,
                ..Default::default()
            });
        });
    })
    .unwrap();
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    match ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantDefinitionsTruncated);
            assert!(locations.is_empty());
        }
        other => panic!("expected empty truncated ShowLocations on zero timeout, got {other:?}"),
    }
}

#[gpui_kit::test]
fn instant_outline_populates_textmate_and_structured_files_without_lsp(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Off;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("outline_proj");
    std::fs::create_dir_all(&root).unwrap();
    let host = FileHost::new(HostId::LOCAL);

    let fixtures: Vec<(&str, &str, Position, Vec<&str>)> = vec![
        (
            "Dockerfile",
            "ARG BASE=rust:1.80\nFROM ${BASE} AS builder\nENV MODE=release\nRUN cargo build\n",
            Position::new(3, 4),
            vec!["builder"],
        ),
        (
            "styles.scss",
            "$accent: #09f;\n@mixin center() { display: flex; }\n.panel {\n  .header {\n    color: $accent;\n  }\n}\n",
            Position::new(4, 6),
            vec![".panel", ".header"],
        ),
        (
            "build.ps1",
            "class Runner {\n    [void] Exec() {\n        Write-Host 'ok'\n    }\n}\nfunction Start-All {}\n",
            Position::new(2, 8),
            vec!["Runner", "Exec"],
        ),
        (
            "App.vue",
            "<template>\n  <div />\n</template>\n<script setup lang=\"ts\">\nfunction renderView() {\n  return 1\n}\n</script>\n<style scoped>\n.app {}\n</style>\n",
            Position::new(5, 4),
            vec!["script", "renderView"],
        ),
        (
            "main.tf",
            "variable \"env\" {\n  default = \"prod\"\n}\nresource \"aws_s3_bucket\" \"logs\" {\n  bucket = \"demo\"\n}\n",
            Position::new(4, 4),
            vec!["resource aws_s3_bucket.logs"],
        ),
        (
            "flake.nix",
            "let\n  ver = \"1.0\";\nin {\n  packages = {\n    default = ver;\n  };\n}\n",
            Position::new(4, 6),
            vec!["packages", "default"],
        ),
        (
            "config.ini",
            "[server]\nhost = 127.0.0.1\nport = 8080\n",
            Position::new(2, 2),
            vec!["server", "port"],
        ),
        (
            "config.yaml",
            "server:\n  tls:\n    enabled: true\n",
            Position::new(2, 6),
            vec!["server", "tls", "enabled"],
        ),
        (
            "Cargo.toml",
            "[package]\nname = \"lyrel\"\nversion = \"0.5.2\"\n",
            Position::new(2, 2),
            vec!["package", "version"],
        ),
        (
            "settings.json",
            "{\n  \"editor\": {\n    \"tabSize\": 4\n  }\n}\n",
            Position::new(2, 6),
            vec!["editor", "tabSize"],
        ),
        (
            "pom.xml",
            "<project name=\"lyrel\">\n  <dependencies>\n    <dependency id=\"gpui\" />\n  </dependencies>\n</project>\n",
            Position::new(2, 8),
            vec!["project#lyrel", "dependencies", "dependency#gpui"],
        ),
    ];

    let win = cx.add_window(|_, _| EmptyView);
    let mut buffers: Vec<(String, BufferId, Position, Vec<&str>)> = Vec::new();
    let panel = win
        .update(cx, |_, window, cx| {
            cx.new(|cx| {
                let mut panel = crate::code_editor::EditorPanelState::new(window, cx);
                for (name, content, caret, expected_chain) in &fixtures {
                    let path = root.join(name);
                    std::fs::write(&path, content).unwrap();
                    let lang = crate::code_editor::language_for_path(&path);
                    let indent = lyrel_document::text::detect_indent(content, lang);
                    let id = panel.buffers.create(
                        host.clone(),
                        path,
                        None,
                        crate::code_editor::BufferKind::Text,
                        (*content).to_string(),
                        lyrel_document::text::TextFormat::default(),
                        lyrel_document::text::EditorConfig::default(),
                        indent,
                        None,
                        window,
                        cx,
                        |p: &mut crate::code_editor::EditorPanelState| &mut p.buffers,
                        |_, _, _| {},
                    );
                    buffers.push(((*name).to_string(), id, *caret, expected_chain.clone()));
                }
                panel
            })
        })
        .unwrap();

    for (name, id, caret, expected_chain) in buffers {
        let outline = win
            .update(cx, |_, _, cx| {
                panel.update(cx, |p, cx| p.outline(id, true, cx))
            })
            .unwrap()
            .unwrap_or_else(|| panic!("expected instant outline for {name}"));
        assert!(
            !outline.is_empty(),
            "expected non-empty instant outline for {name}"
        );
        let chain: Vec<String> = outline
            .chain_at(caret)
            .into_iter()
            .map(|i| outline.symbols[i].name.clone())
            .collect();
        assert_eq!(
            chain, expected_chain,
            "breadcrumb chain mismatch for {name} at {caret:?}"
        );
    }
}

#[gpui_kit::test]
fn instant_find_usages_filters_lexically_scopes_locals_and_respects_caps(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Off;
        cfg.lsp_remote_mode = LspActivationMode::Off;
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("usages_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let file_main = root.join("src").join("main.rs");
    let file_open = root.join("src").join("open_buf.rs");
    let file_ws = root.join("src").join("ws.rs");
    let file_other_lang = root.join("src").join("other.py");

    let main_src = concat!(
        "pub fn compute(item: i32) -> i32 {\n",
        "    let local_val = item + 1;\n",
        "    // compute and local_val in line comment\n",
        "    /* multiline\n",
        "       compute and local_val in block comment */\n",
        "    let msg = \"compute and local_val in string\";\n",
        "    let _ = msg;\n",
        "    local_val + item\n",
        "}\n",
        "fn caller() { let _ = compute(1); }\n",
    );
    // Unsaved open buffer with a real usage plus a duplicate definition that must be filtered out.
    let open_src = concat!(
        "pub fn compute() {}\n",
        "fn from_open() { let _ = compute(2); }\n",
    );
    // On-disk workspace file with a real usage, block comment, string, duplicate definition, and a same-name local.
    let ws_src = concat!(
        "pub fn compute() {}\n",
        "/* block\n",
        "   compute(99)\n",
        "*/\n",
        "const S: &str = \"compute(88)\";\n",
        "fn from_ws() { let _ = compute(3); let _ = local_val; }\n",
    );
    // Unrelated language file that mentions `compute`.
    let py_src = "def use_py():\n    return compute(4)\n";

    std::fs::write(&file_main, main_src).unwrap();
    std::fs::write(&file_open, "// stale disk copy without compute\n").unwrap();
    std::fs::write(&file_ws, ws_src).unwrap();
    std::fs::write(&file_other_lang, py_src).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    let (win, panel, code, ids, events) = open_panel_with_files(
        cx,
        host.clone(),
        vec![root.clone()],
        vec![
            (file_main.clone(), "rust", main_src.to_string()),
            (file_open.clone(), "rust", open_src.to_string()),
        ],
    );

    // 1. Shift+F12 on global `compute` -> finds 3 real usages across current file,
    //    open buffer, and workspace file; excludes comments, block comments, strings,
    //    unrelated language (`other.py`), and definitions (`pub fn compute`).
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(9, 24)); // `compute` in `caller()`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    match ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            let pairs: Vec<(PathBuf, u32)> =
                locations.iter().map(|l| (l.path.clone(), l.line)).collect();
            assert_eq!(
                pairs,
                vec![
                    (file_main.clone(), 9),
                    (file_open.clone(), 1),
                    (file_ws.clone(), 5),
                ],
                "expected only real usages across Rust files, got {locations:?}"
            );
        }
        other => panic!("expected ShowLocations for compute usages, got {other:?}"),
    }

    // 2. Shift+F12 on local variable `local_val` -> stays strictly confined to `file_main`
    //    (excludes `ws.rs`'s `local_val`, comments, strings, and the `let local_val` definition).
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(7, 6)); // `local_val` in `local_val + item`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    match ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            assert_eq!(locations.len(), 1, "expected 1 local usage: {locations:?}");
            assert_eq!(locations[0].path, file_main);
            assert_eq!(locations[0].line, 7);
        }
        other => panic!("expected ShowLocations for local_val usages, got {other:?}"),
    }

    // 3. Result cap -> surfaces SearchHeadingInstantUsagesTruncated.
    win.update(cx, |_, _, cx| {
        panel.update(cx, |p, _| {
            p.set_instant_nav_limits(crate::instant_nav::InstantNavLimits {
                max_results: 2,
                ..Default::default()
            });
        });
    })
    .unwrap();
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(9, 24));
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    match ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsagesTruncated);
            assert_eq!(locations.len(), 2);
        }
        other => panic!("expected truncated ShowLocations, got {other:?}"),
    }

    // 4. Zero timeout guard -> stops cleanly without hanging and surfaces truncation.
    win.update(cx, |_, _, cx| {
        panel.update(cx, |p, _| {
            p.set_instant_nav_limits(crate::instant_nav::InstantNavLimits {
                timeout: Duration::ZERO,
                ..Default::default()
            });
        });
    })
    .unwrap();
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    let ev = events.lock().unwrap().remove(0);
    match ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsagesTruncated);
            assert!(locations.is_empty());
        }
        other => panic!("expected empty truncated ShowLocations on zero timeout, got {other:?}"),
    }

    // 5. Remote mapped FileHost works identically over SharedHost.
    let remote_dir = canonical_tempdir();
    let remote_backing = remote_dir.path().to_path_buf();
    std::fs::create_dir_all(remote_backing.join("repo").join("src")).unwrap();
    let r_main_src = "pub fn remote_op() {}\nfn a() { remote_op(); }\n";
    let r_other_src = "// remote_op()\nfn b() { remote_op(); }\n";
    std::fs::write(
        remote_backing.join("repo").join("src").join("main.rs"),
        r_main_src,
    )
    .unwrap();
    std::fs::write(
        remote_backing.join("repo").join("src").join("other.rs"),
        r_other_src,
    )
    .unwrap();

    let remote_id = HostId::from_connection_key("ssh://remote-487-usages");
    let remote_host = FileHost::mapped(remote_id, &remote_backing);
    let r_root = PathBuf::from("/repo");
    let r_main = PathBuf::from("/repo/src/main.rs");
    let r_other = PathBuf::from("/repo/src/other.rs");

    let (r_win, r_panel, r_code, r_ids, r_events) = open_panel_with_files(
        cx,
        remote_host.clone(),
        vec![r_root],
        vec![(r_main.clone(), "rust", r_main_src.to_string())],
    );
    set_panel_cursor(cx, r_win, &r_panel, r_ids[0], Position::new(1, 10));
    r_win
        .update(cx, |_, window, cx| {
            r_panel.update(cx, |p, cx| p.lsp_find_references(&r_code, window, cx));
        })
        .unwrap();
    pump_until(cx, |_| !r_events.lock().unwrap().is_empty());
    let r_ev = r_events.lock().unwrap().remove(0);
    match r_ev {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            let pairs: Vec<(PathBuf, u32)> =
                locations.iter().map(|l| (l.path.clone(), l.line)).collect();
            assert_eq!(pairs, vec![(r_main, 1), (r_other, 1)]);
        }
        other => panic!("expected remote ShowLocations, got {other:?}"),
    }
}

#[gpui_kit::test]
fn lsp_document_symbols_handoff_replaces_instant_outline_when_ready_and_not_indexing(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("sym_handoff_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"h\"\n").unwrap();
    let file_path = root.join("src").join("lib.rs");
    let source = "fn instant_fn() {}\n";
    std::fs::write(&file_path, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let win = cx.add_window(|_, _| EmptyView);
    let (panel, buf_id) = win
        .update(cx, |_, window, cx| {
            let mut created_id = BufferId::new();
            let panel = cx.new(|cx| {
                let mut panel = crate::code_editor::EditorPanelState::new(window, cx);
                let indent = lyrel_document::text::detect_indent(source, "rust");
                created_id = panel.buffers.create(
                    host.clone(),
                    file_path.clone(),
                    None,
                    crate::code_editor::BufferKind::Text,
                    source.to_string(),
                    lyrel_document::text::TextFormat::default(),
                    lyrel_document::text::EditorConfig::default(),
                    indent,
                    None,
                    window,
                    cx,
                    |p: &mut crate::code_editor::EditorPanelState| &mut p.buffers,
                    |_, _, _| {},
                );
                panel.lsp_sync_buffers(cx);
                panel
            });
            (panel, created_id)
        })
        .unwrap();

    let outline_names = |cx: &mut TestAppContext| -> Vec<String> {
        win.update(cx, |_, _, cx| {
            panel.update(cx, |p, cx| {
                p.outline(buf_id, true, cx)
                    .map(|o| o.symbols.iter().map(|s| s.name.clone()).collect())
                    .unwrap_or_default()
            })
        })
        .unwrap()
    };

    // 1. While LSP is still starting, Instant Navigation populates outline immediately.
    assert_eq!(outline_names(cx), vec!["instant_fn"]);

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(
        cx,
        ServerCapabilities {
            document_symbol_provider: Some(OneOf::Left(true)),
            ..Default::default()
        },
    );

    // Answer the initial documentSymbol request with an authoritative LSP symbol.
    let sym_req = wait_for_method(cx, &mut srv, "textDocument/documentSymbol");
    srv.respond_ok(
        sym_req["id"].clone(),
        json!([
            {
                "name": "lsp_authoritative_sym",
                "kind": 12,
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 0, "character": 18 }
                },
                "selectionRange": {
                    "start": { "line": 0, "character": 3 },
                    "end": { "line": 0, "character": 13 }
                }
            }
        ]),
    );

    // 2. Once ready and not indexing, authoritative LSP symbols replace Instant Navigation
    //    without merging duplicates.
    pump_until(cx, |cx| {
        outline_names(cx) == vec!["lsp_authoritative_sym".to_string()]
    });
    assert_eq!(outline_names(cx), vec!["lsp_authoritative_sym"]);

    // 3. When the server begins indexing (`$/progress` begin), outline falls back
    //    to Instant Navigation until indexing finishes.
    srv.notify(
        "$/progress",
        json!({
            "token": "idx-1",
            "value": { "kind": "begin", "title": "Indexing" }
        }),
    );
    pump_until(cx, |cx| outline_names(cx) == vec!["instant_fn".to_string()]);
    assert_eq!(outline_names(cx), vec!["instant_fn"]);

    // 4. When indexing ends (`$/progress` end), LSP refreshes document symbols and
    //    replaces Instant Navigation again (even with an authoritative empty list).
    srv.notify(
        "$/progress",
        json!({
            "token": "idx-1",
            "value": { "kind": "end" }
        }),
    );
    let sym_req2 = wait_for_method(cx, &mut srv, "textDocument/documentSymbol");
    srv.respond_ok(sym_req2["id"].clone(), json!([]));
    pump_until(cx, |cx| outline_names(cx).is_empty());
    assert!(outline_names(cx).is_empty());
}

#[gpui_kit::test]
fn find_references_falls_back_while_starting_or_indexing_then_trusts_ready_lsp(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cfg.lsp_remote_mode = LspActivationMode::OnDemand;
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("refs_handoff");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"rh\"\n").unwrap();
    let file_main = root.join("src").join("main.rs");
    let file_other = root.join("src").join("other.rs");
    let file_sem = root.join("src").join("sem.rs");
    let main_src = "pub fn target_op() {}\nfn call_one() { target_op(); }\n";
    let other_src = "fn call_two() { target_op(); }\n";
    let sem_src = "fn authoritative_a() {}\nfn authoritative_b() {}\n";
    std::fs::write(&file_main, main_src).unwrap();
    std::fs::write(&file_other, other_src).unwrap();
    std::fs::write(&file_sem, sem_src).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (win, panel, code, ids, events) = open_panel_with_files(
        cx,
        host.clone(),
        vec![root.clone()],
        vec![(file_main.clone(), "rust", main_src.to_string())],
    );

    // 1. Server spawned, handshake NOT yet completed (Phase::Starting) -> Instant Find Usages.
    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_, mut srv) = spawned.lock().unwrap().remove(0);

    set_panel_cursor(cx, win, &panel, ids[0], Position::new(1, 18)); // `target_op`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    match events.lock().unwrap().remove(0) {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            assert_eq!(locations.len(), 2);
        }
        other => panic!("expected Instant Usages during Starting, got {other:?}"),
    }

    // Complete handshake with references_provider enabled.
    srv.handshake(
        cx,
        ServerCapabilities {
            references_provider: Some(OneOf::Left(true)),
            ..Default::default()
        },
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                LspStore::status(HostId::LOCAL, &file_main, "rust", cx),
                Some(LspStatus::Running { .. })
            )
        })
    });

    // 2. Indexing (`$/progress` active) -> Instant Find Usages still serves Shift+F12 immediately.
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "method": "$/progress",
        "params": {
            "token": "ra/indexing",
            "value": { "kind": "begin", "title": "Indexing" }
        }
    }));
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file_main, "rust", cx)
                .is_some_and(|s| s.servers.iter().any(|e| e.progress.is_some()))
        })
    });
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    match events.lock().unwrap().remove(0) {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            assert_eq!(locations.len(), 2);
        }
        other => panic!("expected Instant Usages during Indexing, got {other:?}"),
    }

    // 3. Indexing ends -> LSP is ready and authoritative (no heuristic mixing).
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "method": "$/progress",
        "params": {
            "token": "ra/indexing",
            "value": { "kind": "end" }
        }
    }));
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId::LOCAL, &file_main, "rust", cx)
                .is_some_and(|s| s.servers.iter().all(|e| e.progress.is_none()))
        })
    });

    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    let req = wait_for_method(cx, &mut srv, "textDocument/references");
    let sem_uri = path_to_uri(&file_sem).unwrap();
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": req["id"].clone(),
        "result": [
            {
                "uri": sem_uri.as_str(),
                "range": { "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 18 } }
            },
            {
                "uri": sem_uri.as_str(),
                "range": { "start": { "line": 1, "character": 3 }, "end": { "line": 1, "character": 18 } }
            }
        ]
    }));
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    match events.lock().unwrap().remove(0) {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingReferences);
            assert_eq!(locations.len(), 2);
            assert!(locations.iter().all(|l| l.path == file_sem));
        }
        other => panic!("expected authoritative LSP references, got {other:?}"),
    }

    // 4. Authoritative LSP empty response MUST NOT fall back to Instant Navigation.
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_find_references(&code, window, cx));
    })
    .unwrap();
    let req_empty = wait_for_method(cx, &mut srv, "textDocument/references");
    srv.send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": req_empty["id"].clone(),
        "result": []
    }));
    cx.executor().run_until_parked();
    assert!(
        events.lock().unwrap().is_empty(),
        "empty authoritative LSP references response must not mix in Instant Navigation results"
    );

    // 5. Remote OnDemand workspace: Shift+F12 serves Instant Usages immediately AND opts in LSP.
    let remote_dir = canonical_tempdir();
    let remote_backing = remote_dir.path().to_path_buf();
    std::fs::create_dir_all(remote_backing.join("repo").join("src")).unwrap();
    std::fs::write(
        remote_backing.join("repo").join("Cargo.toml"),
        "[package]\nname = \"ro\"\n",
    )
    .unwrap();
    let r_src = "pub fn r_fn() {}\nfn use_r() { r_fn(); }\n";
    std::fs::write(
        remote_backing.join("repo").join("src").join("main.rs"),
        r_src,
    )
    .unwrap();

    let remote_id = HostId::from_connection_key("ssh://remote-487-ondemand");
    let remote_host = FileHost::mapped(remote_id, &remote_backing);
    remote_host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let remote_spawned = install_spawner(&remote_host);
    let r_root = PathBuf::from("/repo");
    let r_main = PathBuf::from("/repo/src/main.rs");

    let (r_win, r_panel, r_code, r_ids, r_events) = open_panel_with_files(
        cx,
        remote_host.clone(),
        vec![r_root.clone()],
        vec![(r_main.clone(), "rust", r_src.to_string())],
    );
    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(remote_id, &r_main, "rust", cx)
                .is_some_and(|s| s.workspace_root == r_root && !s.active)
        })
    });
    assert_eq!(remote_host.stdio_spawns.load(Ordering::SeqCst), 0);

    set_panel_cursor(cx, r_win, &r_panel, r_ids[0], Position::new(1, 14));
    r_win
        .update(cx, |_, window, cx| {
            r_panel.update(cx, |p, cx| p.lsp_find_references(&r_code, window, cx));
        })
        .unwrap();
    pump_until(cx, |_| {
        !r_events.lock().unwrap().is_empty() && remote_spawned.lock().unwrap().len() == 1
    });
    match r_events.lock().unwrap().remove(0) {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            assert_eq!(locations.len(), 1);
            assert_eq!(locations[0].path, r_main);
            assert_eq!(locations[0].line, 1);
        }
        other => panic!("expected remote Instant Usages with opt-in, got {other:?}"),
    }
}

#[gpui_kit::test]
fn f12_on_definition_pivots_to_instant_find_usages(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    init_review_test_env(cx, |cfg| {
        cfg.lsp_local_mode = LspActivationMode::Off;
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("pivot_proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let file_def = root.join("src").join("def.rs");
    let file_use = root.join("src").join("use_site.rs");
    let def_src = concat!(
        "pub fn pivot_fn(param_x: i32) -> i32 {\n",
        "    let doubled = param_x * 2;\n",
        "    // pivot_fn in comment\n",
        "    doubled + param_x\n",
        "}\n",
        "fn local_caller() { let _ = pivot_fn(1); }\n",
    );
    let use_src = concat!(
        "pub fn pivot_fn() {}\n",
        "fn remote_caller() { let _ = pivot_fn(2); }\n",
    );
    std::fs::write(&file_def, def_src).unwrap();
    std::fs::write(&file_use, use_src).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    let (win, panel, code, ids, events) = open_panel_with_files(
        cx,
        host.clone(),
        vec![root.clone()],
        vec![(file_def.clone(), "rust", def_src.to_string())],
    );

    // 1. F12 with cursor on global definition `pivot_fn` -> pivots to listing usages!
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(0, 9)); // `pivot_fn` in `pub fn pivot_fn`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    match events.lock().unwrap().remove(0) {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            let pairs: Vec<(PathBuf, u32)> =
                locations.iter().map(|l| (l.path.clone(), l.line)).collect();
            assert_eq!(
                pairs,
                vec![(file_def.clone(), 5), (file_use.clone(), 1)],
                "F12 on definition must pivot to real usages only, got {locations:?}"
            );
        }
        other => panic!("expected ShowLocations pivot for F12 on definition, got {other:?}"),
    }

    // 2. F12 with cursor on local parameter definition `param_x` -> pivots to local usages only.
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(0, 18)); // `param_x` in header
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    match events.lock().unwrap().remove(0) {
        NavEvent::ShowLocations {
            heading, locations, ..
        } => {
            assert_eq!(heading, L10nKey::SearchHeadingInstantUsages);
            let lines: Vec<u32> = locations.iter().map(|l| l.line).collect();
            assert_eq!(lines, vec![1, 3]);
            assert!(locations.iter().all(|l| l.path == file_def));
        }
        other => panic!("expected ShowLocations pivot for F12 on param definition, got {other:?}"),
    }

    // 3. F12 with cursor on call site `pivot_fn(1)` -> still jumps to definition, NOT usages!
    set_panel_cursor(cx, win, &panel, ids[0], Position::new(5, 30)); // `pivot_fn` in `local_caller`
    win.update(cx, |_, window, cx| {
        panel.update(cx, |p, cx| p.lsp_go_to_definition(&code, window, cx));
    })
    .unwrap();
    pump_until(cx, |_| !events.lock().unwrap().is_empty());
    match events.lock().unwrap().remove(0) {
        NavEvent::OpenLocationAt {
            path,
            line: 1,
            column: 8,
        } => {
            assert_eq!(path, file_def);
        }
        other => panic!("expected F12 on call site to jump to definition, got {other:?}"),
    }
}

#[gpui_kit::test]
fn remote_lsp_root_discovery_excludes_remote_home_with_git_marker(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    init_review_test_env(cx, |_| {});

    let remote_dir = canonical_tempdir();
    let remote_backing = remote_dir.path().to_path_buf();
    std::fs::create_dir_all(remote_backing.join("home").join("alice").join(".git")).unwrap();
    std::fs::create_dir_all(remote_backing.join("home").join("alice").join("notes")).unwrap();
    let py_src = "x = 1\n";
    std::fs::write(
        remote_backing
            .join("home")
            .join("alice")
            .join("notes")
            .join("n.py"),
        py_src,
    )
    .unwrap();

    let remote_id = HostId::from_connection_key("ssh://remote-home-lsp-524");
    let remote_host = FileHost::mapped(remote_id, &remote_backing);
    let remote_home = PathBuf::from("/home/alice");
    let remote_file = PathBuf::from("/home/alice/notes/n.py");
    let expected_root = PathBuf::from("/home/alice/notes");

    cx.update(|cx| {
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            remote_id,
            Some(remote_home.clone()),
        );
    });

    let (_win, _panel, _code, _ids, _events) = open_panel_with_files(
        cx,
        remote_host.clone(),
        vec![expected_root.clone()],
        vec![(remote_file.clone(), "python", py_src.to_string())],
    );

    pump_until(cx, |cx| {
        cx.update(|cx| {
            cx.try_global::<LspStore>()
                .and_then(|s| s.docs.get(&DocKey::new(remote_id, remote_file.clone())))
                .is_some_and(|d| d.workspace_root.is_some())
        })
    });
    let discovered = cx.update(|cx| {
        LspStore::workspace_snapshot(remote_id, &remote_file, "python", cx)
            .map(|s| s.workspace_root)
    });

    cx.update(|cx| {
        lyrel_ui_base::desktop_lookups::publish_remote_home(cx, remote_id, None);
    });

    assert_eq!(
        discovered.as_ref(),
        Some(&expected_root),
        "remote LSP root discovery must exclude remote $HOME even when .git exists there"
    );
}

#[gpui_kit::test]
fn remote_lsp_launch_uses_remote_override_instead_of_local_windows_path(cx: &mut TestAppContext) {
    use lyrel_foundation::core::config::{
        LspActivationMode, LspServerConfig, LspServerHostOverride,
    };

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_foundation::core::config::Config::default();
        cfg.lsp_remote_mode = LspActivationMode::Auto;
        cfg.lsp_servers.insert(
            "rust-analyzer".into(),
            LspServerConfig {
                enabled: true,
                local: LspServerHostOverride {
                    command: Some(r"C:\Users\dev\.cargo\bin\rust-analyzer.exe".into()),
                    args: Some(vec!["--local-only".into()]),
                    env: BTreeMap::from([("LOCAL_VAR".into(), "1".into())]),
                },
                remote: LspServerHostOverride {
                    command: Some("/opt/rust/bin/rust-analyzer".into()),
                    args: Some(vec!["--remote-arg".into()]),
                    env: BTreeMap::from([("REMOTE_VAR".into(), "yes".into())]),
                },
                ..Default::default()
            },
        );
        cx.set_global(lyrel_ui_base::config::Config(cfg));
    });

    let backing = canonical_tempdir();
    std::fs::create_dir_all(backing.path().join("repo/src")).unwrap();
    std::fs::write(
        backing.path().join("repo/Cargo.toml"),
        "[package]\nname = \"remote_proj\"\n",
    )
    .unwrap();
    std::fs::write(
        backing.path().join("repo/src/lib.rs"),
        "pub fn hello() {}\n",
    )
    .unwrap();

    let host = FileHost::mapped(HostId(77), backing.path());
    // Only the remote override binary exists on this remote host — the local Windows path does not.
    host.register_executable(
        "/opt/rust/bin/rust-analyzer",
        PathBuf::from("/opt/rust/bin/rust-analyzer"),
    );
    let spawned = install_spawner(&host);
    let file = PathBuf::from("/repo/src/lib.rs");

    let (_win, input, _popups, buf) =
        make_buffer(cx, host.clone(), file, "rust", "pub fn hello() {}\n");
    let app_id = input.entity_id();
    cx.update(|cx| {
        LspStore::sync_window(app_id, vec![buf], cx);
    });

    pump_until(cx, |_| !spawned.lock().unwrap().is_empty());

    let guard = spawned.lock().unwrap();
    assert_eq!(guard.len(), 1);
    let (spec, _) = &guard[0];
    assert_eq!(spec.program, "/opt/rust/bin/rust-analyzer");
    assert_eq!(spec.args, vec!["--remote-arg".to_string()]);
    assert!(
        spec.env
            .iter()
            .any(|(k, v)| k == "REMOTE_VAR" && v == "yes"),
        "expected REMOTE_VAR=yes in spawned env, got {:?}",
        spec.env
    );
    assert!(
        !spec.env.iter().any(|(k, _)| k == "LOCAL_VAR"),
        "local-only env var must not leak to remote host: {:?}",
        spec.env
    );
}

#[gpui_kit::test]
fn sftp_host_and_outdated_remote_host_distinguish_lsp_capsule_guidance(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let cfg = lyrel_foundation::core::config::Config {
            lsp_remote_mode: LspActivationMode::Auto,
            ..Default::default()
        };
        cx.set_global(lyrel_ui_base::config::Config(cfg));
    });

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn demo() {}\n").unwrap();

    let sftp_host = FileHost::mapped(HostId(52610), dir.path());
    sftp_host.set_machine_host(false);
    sftp_host.set_lsp_supported(false);

    let legacy_remote = FileHost::mapped(HostId(52611), dir.path());
    legacy_remote.set_machine_host(true);
    legacy_remote.set_lsp_supported(false);

    let path = PathBuf::from("/repo/src/lib.rs");
    let (_w1, in1, _p1, buf1) = make_buffer(
        cx,
        sftp_host.clone(),
        path.clone(),
        "rust",
        "pub fn demo() {}\n",
    );
    let (_w2, in2, _p2, buf2) = make_buffer(
        cx,
        legacy_remote.clone(),
        path.clone(),
        "rust",
        "pub fn demo() {}\n",
    );

    cx.update(|cx| {
        LspStore::sync_window(in1.entity_id(), vec![buf1], cx);
        LspStore::sync_window(in2.entity_id(), vec![buf2], cx);
    });

    pump_until(cx, |cx| {
        cx.update(|cx| {
            LspStore::workspace_snapshot(HostId(52610), &path, "rust", cx)
                .is_some_and(|s| !s.host_supported)
                && LspStore::workspace_snapshot(HostId(52611), &path, "rust", cx)
                    .is_some_and(|s| !s.host_supported)
        })
    });

    cx.update(|cx| {
        let sftp_snap = LspStore::workspace_snapshot(HostId(52610), &path, "rust", cx).unwrap();
        assert!(!sftp_snap.host_supported);
        assert!(!sftp_snap.host_is_machine_host);
        assert!(
            !sftp_snap.can_update_remote_server(),
            "SftpHost must never offer Update Remote Server"
        );
        assert_eq!(
            sftp_snap.unsupported_hint_key(),
            Some(lyrel_ui_base::i18n::L10nKey::LspCapsuleRequiresManagedRemote)
        );

        let legacy_snap = LspStore::workspace_snapshot(HostId(52611), &path, "rust", cx).unwrap();
        assert!(!legacy_snap.host_supported);
        assert!(legacy_snap.host_is_machine_host);
        assert!(
            legacy_snap.can_update_remote_server(),
            "outdated managed RemoteHost should offer Update Remote Server"
        );
        assert_eq!(
            legacy_snap.unsupported_hint_key(),
            Some(lyrel_ui_base::i18n::L10nKey::LspCapsuleUnsupportedHint)
        );
    });
}
