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
