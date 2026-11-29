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
use lyrel_core::core::lsp::{LspActivationMode, LspLanguageConfig};
use lyrel_core::host::{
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

    fn next(&mut self) -> Value {
        loop {
            if let Some(body) = self.frames.next_frame() {
                return serde_json::from_slice(&body).unwrap();
            }
            let chunk = self
                .stdin_rx
                .recv_blocking()
                .expect("client closed stdin before expected message");
            self.frames.push(&chunk);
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

    /// Answer the `initialize` request with `caps`, then drain `initialized`,
    /// `didChangeConfiguration`, and `didOpen` if present.
    fn handshake(&mut self, caps: ServerCapabilities) -> Value {
        let init = self.next();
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
    local_srv.handshake(ServerCapabilities::default());

    let (remote_spec, mut remote_srv) = remote_spawned.lock().unwrap().remove(0);
    assert_eq!(remote_spec.cwd.as_deref(), Some(Path::new("/repo")));
    remote_srv.handshake(ServerCapabilities::default());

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
        let cfg = lyrel_ui_base::config::Config::default();
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::OnDemand);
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
    srv.handshake(ServerCapabilities::default());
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
    pyright.handshake(pyright_caps);
    ruff.handshake(ruff_caps);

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
    let answer_code_action = |srv: &mut InMemoryFakeServer, title: &str| loop {
        let msg = srv.next();
        if msg["method"] == "textDocument/codeAction" {
            let actions = vec![CodeActionOrCommand::CodeAction(CodeAction {
                title: title.to_owned(),
                ..Default::default()
            })];
            srv.respond_ok(msg["id"].clone(), serde_json::to_value(actions).unwrap());
            break;
        }
    };
    answer_code_action(&mut pyright, "Add type annotation");
    answer_code_action(&mut ruff, "Remove unused variable");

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
    let init = srv.handshake(ServerCapabilities::default());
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
    srv.handshake(ServerCapabilities::default());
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
    cx.run_until_parked();
    // Drain shutdown request if sent and answer it so shutdown completes cleanly.
    while let Some(msg) = srv.try_next() {
        if msg["method"] == "shutdown" {
            srv.respond_ok(msg["id"].clone(), Value::Null);
            srv.crash();
            break;
        }
    }
    cx.background_executor.advance_clock(Duration::from_secs(3));
    pump_until(cx, |cx| {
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
        srv.handshake(ServerCapabilities::default());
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
    recovered.handshake(ServerCapabilities::default());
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
        let host = lyrel_core::host::local::new();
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
        let cfg = lyrel_core::core::config::Config::default();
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
                    _tasks: Vec::new(),
                },
            );
            store.docs.insert(
                DocKey::new(HostId::LOCAL, path.clone()),
                Doc {
                    host: host.clone(),
                    host_key: "local".into(),
                    uri: path_to_uri(&path).unwrap(),
                    language_id: "rust",
                    workspace_root: Some(root),
                    host_supported: true,
                    discovered_servers: Vec::new(),
                    servers: vec![key],
                    formatter_server_id: None,
                    version: 0,
                    owner: owner.downgrade(),
                    popups: WeakEntity::new_invalid(),
                    owner_id,
                    app_id: owner.entity_id(),
                    app: WeakEntity::new_invalid(),
                    window: Some(window.into()),
                    sent: Some(text),
                    dirty: false,
                    change_seq: 0,
                    symbols_seq: 0,
                    highlights: None,
                    last_cursor: None,
                    highlight_seq: 0,
                    _cursor_observe: None,
                    diagnostics_by_server: HashMap::new(),
                    problems: (0, 0),
                    gutter_decorations: None,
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
    let cfg = lyrel_core::core::config::Config::default();
    let spec = servers::effective_server_spec("rust-analyzer", &cfg).unwrap();
    let init = initialize_params(Path::new("/repo"), '/', &spec);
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
    srv.handshake(ServerCapabilities::default());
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
    srv.handshake(ServerCapabilities {
        signature_help_provider: Some(lsp_types::SignatureHelpOptions {
            trigger_characters: Some(vec!["(".into(), ",".into()]),
            ..Default::default()
        }),
        ..Default::default()
    });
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
        let msg = srv.next();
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
    let source = "fn greet() -> Foo {}\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let (window, input, _popups, buf) = make_buffer(cx, host.clone(), file.clone(), "rust", source);
    let app_id = EntityId::from(4631u64);
    cx.update(|cx| LspStore::sync_window(app_id, vec![buf], cx));

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);

    let init = srv.handshake(ServerCapabilities {
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: vec![
                        SemanticTokenType::new("function"),
                        SemanticTokenType::new("class"),
                        SemanticTokenType::new("regexp"),
                        SemanticTokenType::new("decorator"),
                    ],
                    token_modifiers: vec![],
                },
                range: Some(true),
                full: None,
                work_done_progress_options: Default::default(),
            },
        )),
        ..Default::default()
    });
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
        let msg = srv.next();
        if msg["method"] == "textDocument/semanticTokens/range" {
            break msg;
        }
    };
    // Return two tokens: "greet" as server type 0 ("function"), "Foo" as server type 1 ("class" -> "type").
    srv.respond_ok(
        req["id"].clone(),
        json!({
            "data": [
                0, 3, 5, 0, 0,
                0, 11, 3, 1, 0
            ]
        }),
    );

    let tokens = await_task(cx, task).unwrap();
    assert_eq!(tokens.data.len(), 2);
    assert_eq!(
        legend.token_types[tokens.data[0].token_type as usize].as_str(),
        "function"
    );
    assert_eq!(
        legend.token_types[tokens.data[1].token_type as usize].as_str(),
        "type"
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
    srv.handshake(ServerCapabilities {
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: vec![SemanticTokenType::new("function")],
                    token_modifiers: vec![],
                },
                range: None,
                full: Some(SemanticTokensFullOptions::Bool(true)),
                work_done_progress_options: Default::default(),
            },
        )),
        ..Default::default()
    });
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
        let msg = srv.next();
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
        if let Some(msg) = srv.try_next() {
            if msg["id"] == 99 {
                break msg;
            }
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
        let msg = srv.next();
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
    srv.handshake(ServerCapabilities {
        color_provider: Some(lsp_types::ColorProviderCapability::Simple(true)),
        ..Default::default()
    });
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
        let msg = srv.next();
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
    use crate::code_editor::{EditorPanelEvent, EditorPanelState, TabCode};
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
                if let EditorPanelEvent::OpenLocationAt { path, line, column } = ev {
                    opened_clone
                        .lock()
                        .unwrap()
                        .push((path.clone(), *line, *column));
                }
            })
            .detach();
            let mut code = TabCode::default();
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
    srv.handshake(ServerCapabilities {
        type_definition_provider: Some(lsp_types::TypeDefinitionProviderCapability::Simple(true)),
        implementation_provider: Some(lsp_types::ImplementationProviderCapability::Simple(true)),
        ..Default::default()
    });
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
        let msg = srv.next();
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
        let msg = srv.next();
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
    use crate::code_editor::{EditorPanelState, TabCode};
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        let mut cfg = lyrel_ui_base::config::Config::default();
        cfg.lsp_local_mode = LspActivationMode::Auto;
        cx.set_global(cfg);
    });

    let dir = canonical_tempdir();
    let root = dir.path().join("prep_rename");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"pr\"\n").unwrap();
    let file = root.join("src").join("lib.rs");
    let source = "fn greet() {}\n";
    std::fs::write(&file, source).unwrap();

    let host = FileHost::new(HostId::LOCAL);
    host.register_executable("rust-analyzer", "/usr/bin/rust-analyzer");
    let spawned = install_spawner(&host);

    let window = cx.add_window(|_, _| EmptyView);
    let (panel, code) = window
        .update(cx, |_, window, cx| {
            let panel = cx.new(|cx| EditorPanelState::new(window, cx));
            let mut code = TabCode::default();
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
    srv.handshake(ServerCapabilities {
        rename_provider: Some(OneOf::Right(lsp_types::RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        ..Default::default()
    });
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
        let msg = srv.next();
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
    cx.update(|cx| panel.update(cx, |panel, _| panel.dismiss_bar()));
    assert!(!cx.update(|cx| panel.read(cx).has_bar()));

    window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.lsp_rename_start(&code, window, cx);
            });
        })
        .unwrap();
    let req2 = loop {
        let msg = srv.next();
        if msg["method"] == "textDocument/prepareRename" {
            break msg;
        }
    };
    srv.respond_ok(req2["id"].clone(), Value::Null);
    cx.run_until_parked();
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
    srv.handshake(ServerCapabilities {
        document_highlight_provider: Some(OneOf::Left(true)),
        ..Default::default()
    });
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
        if let Some(msg) = srv.try_next() {
            if msg["method"] == "textDocument/documentHighlight" {
                break msg;
            }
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
        if let Some(msg) = srv.try_next() {
            if msg["method"] == "textDocument/documentHighlight" {
                break msg;
            }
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
                let p_id = panel.buffers.create(
                    host.clone(),
                    persisted_path.clone(),
                    None,
                    BufferKind::Text,
                    "fn old() {}\n".to_string(),
                    lyrel_document::text::TextFormat::default(),
                    lyrel_document::text::EditorConfig::default(),
                    indent,
                    persisted_mtime,
                    window,
                    cx,
                    |p: &mut EditorPanelState| &mut p.buffers,
                    |p: &mut EditorPanelState, id, cx| {
                        p.schedule_auto_save(id, cx);
                    },
                );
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
                    Some(DiskConflict::Changed(conflict_mtime));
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
    use crate::code_editor::{BufferKind, EditorPanelState};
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
                p.set_format_on_save_timeout(Duration::from_millis(80));
                p
            });
            let indent = lyrel_document::text::detect_indent("fn a(){}\n", "rust");
            let id = panel.update(cx, |panel, cx| {
                let id = panel.buffers.create(
                    host.clone(),
                    file.clone(),
                    None,
                    BufferKind::Text,
                    "fn a(){}\n".to_string(),
                    lyrel_document::text::TextFormat::default(),
                    lyrel_document::text::EditorConfig::default(),
                    indent,
                    mtime,
                    window,
                    cx,
                    |p: &mut EditorPanelState| &mut p.buffers,
                    |p: &mut EditorPanelState, id, cx| {
                        p.schedule_auto_save(id, cx);
                    },
                );
                panel.lsp_sync_buffers(cx);
                id
            });
            (panel, id)
        })
        .unwrap();

    pump_until(cx, |_| spawned.lock().unwrap().len() == 1);
    let (_spec, mut srv) = spawned.lock().unwrap().remove(0);
    srv.handshake(ServerCapabilities {
        document_formatting_provider: Some(OneOf::Left(true)),
        ..Default::default()
    });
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
    let fmt_req = loop {
        cx.run_until_parked();
        if let Some(msg) = srv.try_next() {
            if msg["method"] == "textDocument/formatting" {
                break msg;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    };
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
                panel.save(buf_id, false, &root, window, cx);
            });
        })
        .unwrap();
    let _timeout_req = loop {
        cx.run_until_parked();
        if let Some(msg) = srv.try_next() {
            if msg["method"] == "textDocument/formatting" {
                break msg;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    };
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
