// Whole-window GPUI consumer tests for remote drag-and-drop upload-then-deliver
// path insertion (#571).
//
// Exercises real `LyrelApp` windows, `TerminalView::drop_files`, off-thread
// `Host` upload fixtures with controllable gating/cancellation/errors, focus
// switching across panes, target-state verification, and `Notification` /
// clipboard fallback behavior.

struct GatedRemoteWriter {
    path: std::path::PathBuf,
    buf: Vec<u8>,
    files: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Vec<u8>>>>,
    release_rx: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    started_tx: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
}

impl lyrel_core::host::HostWrite for GatedRemoteWriter {
    fn write_segment(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(tx) = self.started_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        if let Some(rx) = self.release_rx.lock().unwrap().take() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(10));
        }
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn commit(mut self: Box<Self>) -> std::io::Result<lyrel_core::host::Meta> {
        let len = self.buf.len() as u64;
        self.files
            .lock()
            .unwrap()
            .insert(self.path.clone(), std::mem::take(&mut self.buf));
        Ok(lyrel_core::host::Meta {
            is_dir: false,
            is_symlink: false,
            len,
            mtime: None,
            readonly: false,
        })
    }

    fn cancel(mut self: Box<Self>) {
        self.buf.clear();
    }
}

struct SharedGatedHost {
    id: lyrel_core::host::HostId,
    dirs: std::sync::Mutex<Vec<std::path::PathBuf>>,
    files: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Vec<u8>>>>,
    started_tx: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
    release_rx: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
}

impl SharedGatedHost {
    fn new(
        host_name: &str,
    ) -> (
        std::sync::Arc<Self>,
        crate::legacy_terminal::route::PaneWorkspace,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let target = lyrel_ui_base::session::RemoteTarget::direct("dev", host_name, 22);
        let id = target.host_id();
        let workspace = crate::legacy_terminal::route::PaneWorkspace {
            workspace: lyrel_ui_base::session::WorkspaceId::new(),
            target,
            spec: None,
            label: Some(host_name.to_string()),
            resize_echo: false,
        };
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let host = std::sync::Arc::new(Self {
            id,
            dirs: std::sync::Mutex::new(Vec::new()),
            files: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            started_tx: std::sync::Arc::new(std::sync::Mutex::new(Some(started_tx))),
            release_rx: std::sync::Arc::new(std::sync::Mutex::new(Some(release_rx))),
        });
        (host, workspace, started_rx, release_tx)
    }
}

impl lyrel_core::host::Host for SharedGatedHost {
    fn id(&self) -> lyrel_core::host::HostId {
        self.id
    }
    fn os(&self) -> Option<&str> {
        Some("linux")
    }
    fn separator(&self) -> char {
        '/'
    }
    fn is_absolute(&self, p: &std::path::Path) -> bool {
        lyrel_core::host::path::is_absolute(p, '/')
    }
    fn read_dir(
        &self,
        _: &std::path::Path,
        _: Option<&std::path::Path>,
    ) -> std::io::Result<Vec<lyrel_core::host::Entry>> {
        unimplemented!()
    }
    fn stat(&self, p: &std::path::Path) -> std::io::Result<lyrel_core::host::Meta> {
        let is_dir = self.dirs.lock().unwrap().iter().any(|d| d == p);
        Ok(lyrel_core::host::Meta {
            is_dir,
            is_symlink: false,
            len: 0,
            mtime: None,
            readonly: false,
        })
    }
    fn read_file(&self, _: &std::path::Path, _: u64) -> std::io::Result<Vec<u8>> {
        unimplemented!()
    }
    fn canonicalize(&self, p: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        Ok(p.to_path_buf())
    }
    fn search(
        &self,
        _: &[std::path::PathBuf],
        _: &str,
        _: usize,
        _: usize,
        _: bool,
    ) -> std::io::Result<Vec<lyrel_core::host::SearchHit>> {
        unimplemented!()
    }
    fn search_content(
        &self,
        _: &[std::path::PathBuf],
        _: &lyrel_core::host::ContentQuery,
        _: &lyrel_core::host::ContentLimits,
    ) -> std::io::Result<lyrel_core::host::ContentResults> {
        unimplemented!()
    }
    fn write_file(&self, _: &std::path::Path, _: &[u8]) -> std::io::Result<lyrel_core::host::Meta> {
        unimplemented!()
    }
    fn open_write(
        &self,
        p: &std::path::Path,
    ) -> std::io::Result<Box<dyn lyrel_core::host::HostWrite>> {
        Ok(Box::new(GatedRemoteWriter {
            path: p.to_path_buf(),
            buf: Vec::new(),
            files: self.files.clone(),
            release_rx: self.release_rx.clone(),
            started_tx: self.started_tx.clone(),
        }))
    }
    fn create_file_new(&self, _: &std::path::Path) -> std::io::Result<()> {
        unimplemented!()
    }
    fn create_dir(&self, p: &std::path::Path, _: bool) -> std::io::Result<()> {
        self.dirs.lock().unwrap().push(p.to_path_buf());
        Ok(())
    }
    fn remove(&self, _: &std::path::Path, _: bool) -> std::io::Result<()> {
        unimplemented!()
    }
    fn rename(&self, _: &std::path::Path, _: &std::path::Path) -> std::io::Result<()> {
        unimplemented!()
    }
    fn repo_root(&self, _: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
        unimplemented!()
    }
    fn git(&self, _: &std::path::Path, _: &[&str]) -> std::io::Result<lyrel_core::host::Output> {
        unimplemented!()
    }
    fn shells(&self) -> std::io::Result<lyrel_core::host::ShellInventory> {
        unimplemented!()
    }
    fn watch(&self, _: &[std::path::PathBuf]) -> std::io::Result<lyrel_core::host::WatchSub> {
        unimplemented!()
    }
}

fn remote_drag_drop_attach_pane(
    app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
    vcx: &mut gpui_kit::VisualTestContext,
    pane_id: u64,
    workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
) -> (gpui_kit::Entity<TerminalView>, Stream) {
    let (client, daemon) = test_stream_pair();
    let view = app.update_in(vcx, |app, window, cx| {
        let terminal = RemoteTerminal::from_stream(client, TermSize::new(80, 24)).unwrap();
        let view = cx.new(|cx| {
            let mut tv = TerminalView::with_terminal(terminal, pane_id, window, cx);
            tv.set_workspace(workspace);
            tv
        });
        crate::ui::app::LyrelApp::watch_terminal(&view, window, cx);
        app.tabs.clear();
        app.tabs
            .push(crate::ui::tab::Tab::new(crate::ui::pane::Pane::leaf(
                crate::ui::pane::PaneSlot::Ready(view.clone()),
            )));
        app.tabs.select(0);
        let focus = view.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        cx.notify();
        view
    });
    (view, daemon)
}

fn wait_upload_started(
    vcx: &mut gpui_kit::VisualTestContext,
    started_rx: &std::sync::mpsc::Receiver<()>,
) {
    for _ in 0..400 {
        vcx.run_until_parked();
        if started_rx.try_recv().is_ok() {
            vcx.run_until_parked();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("timed out waiting for off-thread upload to start");
}

fn remote_drag_drop_prime_prompt(
    view: &gpui_kit::Entity<TerminalView>,
    daemon: &mut Stream,
    vcx: &mut gpui_kit::VisualTestContext,
) {
    DaemonMsg::Prompt {
        active: true,
        at_prompt: true,
        last_exit: Some(0),
    }
    .encode(daemon)
    .unwrap();
    for _ in 0..400 {
        vcx.run_until_parked();
        if view.read_with(vcx, |v, _| v.input_active()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("timed out waiting for inline PromptInput to activate");
}

#[gpui_kit::test]
fn remote_drag_drop_waits_for_entire_batch_with_progress_then_inserts_once_in_drop_order(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (remote_host, workspace, started_rx, release_tx) = SharedGatedHost::new("remote-batch");
    let host_id = remote_host.id;
    vcx.update(|_, cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, remote_host.clone());
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            host_id,
            Some(std::path::PathBuf::from("/home/dev")),
        );
    });

    let (view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 101, Some(workspace));
    remote_drag_drop_prime_prompt(&view, &mut daemon, &mut vcx);

    let tmp = tempfile::tempdir().unwrap();
    let f1 = tmp.path().join("first.txt");
    let f2 = tmp.path().join("second.txt");
    std::fs::write(&f1, b"one").unwrap();
    std::fs::write(&f2, b"two").unwrap();

    view.update(&mut vcx, |v, cx| {
        v.drop_files(&gpui_kit::ExternalPaths(vec![f1.clone(), f2.clone()].into()), cx);
    });

    // Wait until the off-thread upload has entered the gated host.
    wait_upload_started(&mut vcx, &started_rx);

    // While uploading: nothing pasted yet, and progress/cancel controls are active.
    view.read_with(&vcx, |v, _| {
        assert_eq!(
            v.input.editor().text(),
            "",
            "remote paths must not be pasted before the entire batch finishes"
        );
        let progress = v.remote_upload_progress();
        assert_eq!(progress.len(), 1);
        assert_eq!(progress[0].files_total, 2);
        assert!(!progress[0].cancelled);
    });

    // Release the upload gate and wait for completion.
    let _ = release_tx.send(());
    for _ in 0..400 {
        vcx.run_until_parked();
        let done = view.read_with(&vcx, |v, _| v.remote_upload_progress().is_empty());
        if done {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let pasted = view.read_with(&vcx, |v, _| v.input.editor().text().to_string());
    let first_ix = pasted
        .find("/home/dev/.cache/lyrel/clipboard/paste-")
        .expect("expected first remote path in editor");
    let first_end = pasted
        .find("first.txt")
        .expect("expected first.txt in pasted remote paths");
    let second_end = pasted
        .find("second.txt")
        .expect("expected second.txt in pasted remote paths");
    assert!(first_ix < first_end);
    assert!(
        first_end < second_end,
        "remote paths must be inserted in drop order, got: {pasted:?}"
    );
    assert_eq!(
        pasted.matches("first.txt").count(),
        1,
        "paths must be inserted once, got: {pasted:?}"
    );
}

#[gpui_kit::test]
fn remote_drag_drop_switching_focus_delivers_to_original_pane_without_stealing_focus(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (remote_host, workspace, started_rx, release_tx) = SharedGatedHost::new("remote-focus");
    let host_id = remote_host.id;
    vcx.update(|_, cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, remote_host.clone());
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            host_id,
            Some(std::path::PathBuf::from("/home/dev")),
        );
    });

    let (client_a, mut daemon_a) = test_stream_pair();
    let (client_b, _daemon_b) = test_stream_pair();
    let (pane_a, pane_b) = app.update_in(&mut vcx, |app, window, cx| {
        let term_a = RemoteTerminal::from_stream(client_a, TermSize::new(80, 24)).unwrap();
        let term_b = RemoteTerminal::from_stream(client_b, TermSize::new(80, 24)).unwrap();
        let pane_a = cx.new(|cx| {
            let mut tv = TerminalView::with_terminal(term_a, 201, window, cx);
            tv.set_workspace(Some(workspace));
            tv
        });
        let pane_b = cx.new(|cx| TerminalView::with_terminal(term_b, 202, window, cx));
        crate::ui::app::LyrelApp::watch_terminal(&pane_a, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_b, window, cx);
        app.tabs.clear();
        app.tabs
            .push(crate::ui::tab::Tab::new(crate::ui::pane::Pane::leaf(
                crate::ui::pane::PaneSlot::Ready(pane_a.clone()),
            )));
        app.tabs
            .push(crate::ui::tab::Tab::new(crate::ui::pane::Pane::leaf(
                crate::ui::pane::PaneSlot::Ready(pane_b.clone()),
            )));
        app.tabs.select(0);
        let focus_a = pane_a.read(cx).focus_handle.clone();
        window.focus(&focus_a, cx);
        cx.notify();
        (pane_a, pane_b)
    });

    remote_drag_drop_prime_prompt(&pane_a, &mut daemon_a, &mut vcx);

    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("notes.md");
    std::fs::write(&file, b"hello").unwrap();

    pane_a.update(&mut vcx, |v, cx| {
        v.drop_files(&gpui_kit::ExternalPaths(vec![file.clone()].into()), cx);
    });
    wait_upload_started(&mut vcx, &started_rx);

    // Switch to tab 1 and focus pane B while upload is in flight.
    app.update_in(&mut vcx, |app, window, cx| {
        app.tabs.select(1);
        let focus_b = pane_b.read(cx).focus_handle.clone();
        window.focus(&focus_b, cx);
        cx.notify();
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert!(
            pane_b.read(cx).focus_handle.is_focused(window),
            "pane B should be focused before upload completes"
        );
    });

    // Finish upload.
    let _ = release_tx.send(());
    for _ in 0..400 {
        vcx.run_until_parked();
        if pane_a.read_with(&vcx, |v, _| v.remote_upload_progress().is_empty()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // Paths delivered to original pane A, while focus stays on pane B!
    let pane_a_text = pane_a.read_with(&vcx, |v, _| v.input.editor().text().to_string());
    assert!(
        pane_a_text.contains("notes.md"),
        "expected remote path in pane A, got: {pane_a_text:?}"
    );
    vcx.update(|window, cx| {
        assert!(
            pane_b.read(cx).focus_handle.is_focused(window),
            "pane B must keep keyboard focus after pane A finishes upload"
        );
        assert!(
            !pane_a.read(cx).focus_handle.is_focused(window),
            "pane A must not steal focus on delivery"
        );
    });
}

#[gpui_kit::test]
fn remote_drag_drop_target_changed_shows_files_uploaded_with_copy_remote_path_action(
    cx: &mut TestAppContext,
) {
    use lyrel_core::host::transfer::{BatchTransferSummary, FileTransferResult};

    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let workspace = crate::legacy_terminal::route::PaneWorkspace {
        workspace: lyrel_ui_base::session::WorkspaceId::new(),
        target: lyrel_ui_base::session::RemoteTarget::direct("dev", "remote-fallback", 22),
        spec: None,
        label: Some("remote-fallback".into()),
        resize_echo: false,
    };
    let (view, mut daemon) =
        remote_drag_drop_attach_pane(&app, &mut vcx, 301, Some(workspace.clone()));
    remote_drag_drop_prime_prompt(&view, &mut daemon, &mut vcx);

    let summary = BatchTransferSummary::new(vec![FileTransferResult::completed(
        "/local/report.pdf",
        Some("/home/dev/.cache/lyrel/clipboard/paste-1/report.pdf".into()),
        42,
        None,
        None,
    )]);

    // 1. Original draft submitted during upload -> fallback to "Files uploaded" + Copy remote path.
    let snap_submitted = view.read_with(&vcx, |v, cx| v.capture_delivery_target(cx));
    view.update(&mut vcx, |v, cx| {
        v.input.editor_mut().insert_str("echo hi");
        v.submit_command(cx);
    });
    let outcome = view.update_in(&mut vcx, |v, window, cx| {
        v.finish_remote_upload_batch(1, "dev@remote", &snap_submitted, &summary, window, cx)
    });
    assert_eq!(outcome, RemoteDeliveryOutcome::FallbackCopyRemotePath);
    assert_eq!(view.read_with(&vcx, |v, _| v.input.editor().text().to_string()), "");
    let fallback_text = view
        .read_with(&vcx, |v, _| v.remote_upload_fallback_text().map(str::to_owned))
        .expect("fallback copy text should be held");
    assert!(fallback_text.contains("report.pdf"));

    // Invoking Copy remote path writes the remote path to the clipboard.
    assert!(view.update(&mut vcx, |v, cx| v.copy_remote_upload_fallback(cx)));
    let clip = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clip.as_deref(), Some(fallback_text.as_str()));

    // Notification history recorded "Files uploaded".
    vcx.run_until_parked();
    let has_files_uploaded = vcx.update(|_, cx| {
        lyrel_ui_base::notification_history::history(cx)
            .read(cx)
            .records()
            .any(|r| r.message().contains(t(L10nKey::RemoteUploadFilesUploadedTitle)))
    });
    assert!(has_files_uploaded, "expected Files uploaded notice in inbox");

    // 2. New draft started during upload -> fallback, new draft untouched.
    let snap_new_draft = view.read_with(&vcx, |v, cx| v.capture_delivery_target(cx));
    view.update(&mut vcx, |v, _| {
        v.input.editor_mut().insert_str("vim ");
    });
    let outcome = view.update_in(&mut vcx, |v, window, cx| {
        v.finish_remote_upload_batch(2, "dev@remote", &snap_new_draft, &summary, window, cx)
    });
    assert_eq!(outcome, RemoteDeliveryOutcome::FallbackCopyRemotePath);
    assert_eq!(
        view.read_with(&vcx, |v, _| v.input.editor().text().to_string()),
        "vim ",
        "new draft must not be corrupted by delayed upload"
    );

    // 3. Receiving program changed (e.g. foreground agent started) -> fallback.
    let snap_prog = view.read_with(&vcx, |v, cx| v.capture_delivery_target(cx));
    DaemonMsg::Agent(Some(lyrel_core::core::cli_agent::CLIAgent::Pi))
        .encode(&mut daemon)
        .unwrap();
    for _ in 0..400 {
        vcx.run_until_parked();
        if view.read_with(&vcx, |v, _| v.terminal.foreground_agent().is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let outcome = view.update_in(&mut vcx, |v, window, cx| {
        v.finish_remote_upload_batch(3, "dev@remote", &snap_prog, &summary, window, cx)
    });
    assert_eq!(outcome, RemoteDeliveryOutcome::FallbackCopyRemotePath);

    // 4. Target state cannot be confirmed (no shell integration, no known agent) -> fallback.
    let (raw_view, _raw_daemon) =
        remote_drag_drop_attach_pane(&app, &mut vcx, 302, Some(workspace));
    let snap_unverifiable = raw_view.read_with(&vcx, |v, cx| v.capture_delivery_target(cx));
    let outcome = raw_view.update_in(&mut vcx, |v, window, cx| {
        v.finish_remote_upload_batch(4, "dev@remote", &snap_unverifiable, &summary, window, cx)
    });
    assert_eq!(outcome, RemoteDeliveryOutcome::FallbackCopyRemotePath);
}

#[gpui_kit::test]
fn remote_drag_drop_cancel_and_failure_outcomes_leave_input_untouched_and_name_files(
    cx: &mut TestAppContext,
) {
    use lyrel_core::host::transfer::{BatchTransferSummary, FileTransferResult, TransferOutcome};

    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (remote_host, workspace, started_rx, release_tx) = SharedGatedHost::new("remote-cancel");
    let host_id = remote_host.id;
    vcx.update(|_, cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, remote_host.clone());
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            host_id,
            Some(std::path::PathBuf::from("/home/dev")),
        );
    });

    let (view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 401, Some(workspace));
    remote_drag_drop_prime_prompt(&view, &mut daemon, &mut vcx);

    let tmp = tempfile::tempdir().unwrap();
    let f1 = tmp.path().join("cancel_me.bin");
    let f2 = tmp.path().join("queued.bin");
    std::fs::write(&f1, b"payload1").unwrap();
    std::fs::write(&f2, b"payload2").unwrap();

    // Part A: Cancel in flight via public cancel control.
    view.update(&mut vcx, |v, cx| {
        v.drop_files(&gpui_kit::ExternalPaths(vec![f1.clone(), f2.clone()].into()), cx);
    });
    wait_upload_started(&mut vcx, &started_rx);

    let batch_id = view.read_with(&vcx, |v, _| v.remote_upload_progress()[0].batch_id);
    assert!(view.update(&mut vcx, |v, cx| v.cancel_remote_upload(batch_id, cx)));
    let _ = release_tx.send(());

    for _ in 0..400 {
        vcx.run_until_parked();
        if view.read_with(&vcx, |v, _| v.remote_upload_progress().is_empty()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert_eq!(
        view.read_with(&vcx, |v, _| v.input.editor().text().to_string()),
        "",
        "cancelled upload must leave terminal input untouched and never paste local paths"
    );
    let named_cancelled = vcx.update(|_, cx| {
        lyrel_ui_base::notification_history::history(cx)
            .read(cx)
            .records()
            .any(|r| r.message().contains("cancel_me.bin"))
    });
    assert!(named_cancelled, "notification must name affected cancelled file");

    // Part B: Failed, TaskVanished, Stalled, and ResultUnknown all leave input untouched.
    let snap = view.read_with(&vcx, |v, cx| v.capture_delivery_target(cx));
    for (idx, (outcome, fname)) in [
        (TransferOutcome::Failed, "err_file.txt"),
        (TransferOutcome::TaskVanished, "vanished_file.txt"),
        (TransferOutcome::Stalled, "stalled_file.txt"),
        (TransferOutcome::ResultUnknown, "unknown_file.txt"),
    ]
    .into_iter()
    .enumerate()
    {
        let summary = BatchTransferSummary::new(vec![FileTransferResult::with_outcome(
            format!("/local/{fname}"),
            Some(format!("/home/dev/.cache/lyrel/clipboard/paste-x/{fname}")),
            outcome,
            0,
            None,
        )]);
        let verdict = view.update_in(&mut vcx, |v, window, cx| {
            v.finish_remote_upload_batch(10 + idx as u64, "dev@remote", &snap, &summary, window, cx)
        });
        assert_eq!(verdict, RemoteDeliveryOutcome::Incomplete);
        assert_eq!(
            view.read_with(&vcx, |v, _| v.input.editor().text().to_string()),
            "",
            "{outcome:?} must never paste local or remote path into terminal input"
        );
        let named = vcx.update(|_, cx| {
            lyrel_ui_base::notification_history::history(cx)
                .read(cx)
                .records()
                .any(|r| r.message().contains(fname))
        });
        assert!(named, "notification must name affected file {fname} for {outcome:?}");
    }
}
