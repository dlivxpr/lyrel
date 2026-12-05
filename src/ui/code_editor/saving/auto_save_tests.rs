use super::*;
use crate::ui::code_editor::test_host::{FileHost, canonical_tempdir};
use lyrel_ui_base::actions::EditorSave;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::host_ops::Host as _;
use lyrel_workbench_editor::code_editor::saving::AUTO_SAVE_DELAY;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

fn open(
    cx: &mut TestAppContext,
    dir: &Path,
    name: &str,
    bytes: &[u8],
) -> (
    Entity<LyrelApp>,
    VisualTestContext,
    Arc<FileHost>,
    PathBuf,
    Vec<crate::daemon::transport::Stream>,
) {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    let host = FileHost::new(HostId(755));
    let (app, mut vcx, streams) = harness_with_tabs(cx, 1);
    vcx.update(|_, cx| cx.global_mut::<Config>().editor_auto_save = true);
    open_on(&app, &mut vcx, &host, &path);
    (app, vcx, host, path, streams)
}

fn open_on(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext, host: &Arc<FileHost>, path: &Path) {
    app.update_in(vcx, |app, window, cx| {
        app.editor_open_on_host(host.clone(), path, window, cx)
    });
    wait_until(vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx).is_some_and(|file| file.path == path)
        })
    });
}

fn edit(vcx: &mut VisualTestContext, text: &str) {
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input(text, cx);
    });
    settle(vcx);
}

fn prepend_to_markdown(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) {
    app.update_in(vcx, |app, window, cx| {
        let view = app
            .active_buffer(cx)
            .unwrap()
            .input
            .markdown()
            .unwrap()
            .clone();
        view.update(cx, |view, cx| {
            view.select_range(0..0, cx);
            view.focus_handle(cx).focus(window, cx);
        });
    });
    vcx.update(|window, cx| window.input("!", cx));
}

fn advance(vcx: &mut VisualTestContext, duration: Duration) {
    settle(vcx);
    vcx.executor().advance_clock(duration);
    settle(vcx);
}

fn wait_for_save(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext, dirty: bool) {
    wait_until(vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .is_some_and(|file| !file.saving && file.dirty == dirty)
        })
    });
}

#[gpui_kit::test]
fn auto_save_catches_up_after_the_debounce_elapsed_during_a_write(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    std::fs::write(
        dir.path().join(".editorconfig"),
        "root = true\n[*]\ninsert_final_newline = true\ntrim_trailing_whitespace = true\n",
    )
    .unwrap();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "typing.txt", b"original\n");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "last edit  ");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    assert_eq!(std::fs::read(&path).unwrap(), b"original\n");

    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);
    assert_eq!(std::fs::read(&path).unwrap(), b"first");
    advance(&mut vcx, AUTO_SAVE_DELAY / 2);
    assert_eq!(host.writes.load(Ordering::SeqCst), 1);
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_for_save(&app, &mut vcx, false);
    assert_eq!(std::fs::read(&path).unwrap(), b"last edit  ");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    assert_eq!(host.writes.load(Ordering::SeqCst), 2);
}

#[gpui_kit::test]
fn auto_save_persists_undo_even_when_it_temporarily_matches_disk(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let original = b"\xef\xbb\xbf# Heading\r\nBody  \nEnd\r\n";
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "undo.md", original);
    let release = host.pause_next_write();
    prepend_to_markdown(&app, &mut vcx);
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    vcx.dispatch_action(gpui_kit::component::input::Undo);
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    app.read_with(&vcx, |app, cx| {
        assert!(!app.active_buffer(cx).unwrap().dirty)
    });

    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"\xef\xbb\xbf!# Heading\r\nBody  \nEnd\r\n"
    );
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_for_save(&app, &mut vcx, false);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(host.writes.load(Ordering::SeqCst), 2);
}

#[gpui_kit::test]
fn auto_save_rechecks_the_setting_when_the_follow_up_timer_fires(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "disabled.txt", b"original");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "keep in editor");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);
    vcx.update(|_, cx| cx.global_mut::<Config>().editor_auto_save = false);
    advance(&mut vcx, AUTO_SAVE_DELAY * 3);
    wait_for_save(&app, &mut vcx, true);
    assert_eq!(std::fs::read(&path).unwrap(), b"first");
    assert_eq!(host.writes.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn auto_save_does_not_overwrite_an_external_change_before_the_follow_up(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "conflict.txt", b"original");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "keep in editor");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);

    std::fs::write(&path, b"external change").unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
        .unwrap();
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .is_some_and(|file| file.conflict.is_some() && file.dirty && !file.saving)
        })
    });
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    assert_eq!(std::fs::read(&path).unwrap(), b"external change");
    assert_eq!(host.writes.load(Ordering::SeqCst), 2);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.active_buffer(cx)
                .unwrap()
                .input
                .text()
                .unwrap()
                .read(cx)
                .text()
                .to_string(),
            "keep in editor"
        );
    });
    assert!(!vcx.has_pending_prompt());
}

#[gpui_kit::test]
fn auto_save_reports_a_failed_write_without_retrying_queued_edits(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "failed.txt", b"original");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "unsaved");
    // Dropping the release sender makes the in-flight Host write fail.
    drop(release);
    wait_for_save(&app, &mut vcx, true);
    vcx.read(|cx| {
        assert!(
            crate::ui::notification_history::history(cx)
                .read(cx)
                .records()
                .any(|record| record.message().contains("failed.txt"))
        );
    });
    advance(&mut vcx, AUTO_SAVE_DELAY * 3);
    wait_for_save(&app, &mut vcx, true);
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
    assert_eq!(host.writes.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn auto_save_leaves_untitled_and_readonly_documents_alone(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let png = lyrel_workbench_editor::code_editor::test_host::noise_png(2, 2);
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "still.png", &png);
    app.read_with(&vcx, |app, cx| {
        assert!(app.active_buffer(cx).unwrap().input.image().is_some());
    });
    vcx.dispatch_action(EditorSave);
    vcx.update(|window, cx| window.input("ignored", cx));
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    assert_eq!(std::fs::read(&path).unwrap(), png);
    vcx.dispatch_action(EditorNewFile);
    settle(&mut vcx);
    edit(&mut vcx, "scratch text");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    app.read_with(&vcx, |app, cx| {
        let file = app.active_buffer(cx).unwrap();
        assert!(file.untitled.is_some() && file.dirty);
    });
    assert!(!vcx.has_pending_prompt());
    assert_eq!(host.writes.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn auto_save_prioritizes_an_explicit_save_as_target(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "source.txt", b"original");
    let target = dir.path().join("chosen.txt");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "new target text");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    vcx.dispatch_action(EditorSaveAs);
    settle(&mut vcx);

    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    assert_eq!(std::fs::read(&path).unwrap(), b"first");
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input(&target.display().to_string(), cx);
        window.press("enter", cx);
    });
    wait_for_save(&app, &mut vcx, false);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.active_buffer(cx).unwrap().path, target);
    });
    assert_eq!(std::fs::read(&target).unwrap(), b"new target text");
    assert_eq!(std::fs::read(&path).unwrap(), b"first");
    assert_eq!(host.writes.load(Ordering::SeqCst), 2);
}

#[gpui_kit::test]
fn auto_save_preserves_the_queued_save_as_target_when_the_old_write_fails(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "source.txt", b"original");
    let target = dir.path().join("chosen.txt");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "new target text");
    app.update_in(&mut vcx, |app, window, cx| {
        let id = app.active_buffer(cx).unwrap().id();
        app.editor.update(cx, |editor, cx| {
            editor.save_at(id, false, Some(target.clone()), dir.path(), window, cx);
        });
    });
    drop(release);
    wait_for_save(&app, &mut vcx, false);
    assert_eq!(std::fs::read(&target).unwrap(), b"new target text");
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
    assert_eq!(host.writes.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn auto_save_resumes_when_the_save_as_bar_is_cancelled(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "resume.txt", b"original");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "newer");
    vcx.dispatch_action(EditorSaveAs);
    settle(&mut vcx);
    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);
    advance(&mut vcx, AUTO_SAVE_DELAY);
    assert_eq!(std::fs::read(&path).unwrap(), b"first");

    app.update_in(&mut vcx, |app, window, cx| app.editor_close_bar(window, cx));
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_for_save(&app, &mut vcx, false);
    assert_eq!(std::fs::read(&path).unwrap(), b"newer");
    assert_eq!(host.writes.load(Ordering::SeqCst), 2);
}

#[gpui_kit::test]
fn auto_save_does_not_redirect_a_follow_up_to_a_renamed_buffer(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "original.txt", b"original");
    let moved = dir.path().join("moved.txt");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "newer");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);

    std::fs::rename(&path, &moved).unwrap();
    app.update_in(&mut vcx, |app, _, cx| {
        app.editor_path_moved(host.id(), &path, &moved, cx)
    });
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    wait_for_save(&app, &mut vcx, true);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.active_buffer(cx).unwrap().path, moved);
    });
    assert_eq!(std::fs::read(&moved).unwrap(), b"first");
    assert!(!path.exists());
    assert_eq!(host.writes.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn auto_save_retires_a_close_requested_before_a_new_edit(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) = open(cx, dir.path(), "close.txt", b"original");
    let release = host.pause_next_write();
    edit(&mut vcx, "first");
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_close_file(0, window, cx)
    });
    settle(&mut vcx);
    vcx.simulate_prompt_answer(t(L10nKey::Save));
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    edit(&mut vcx, "newer");
    advance(&mut vcx, AUTO_SAVE_DELAY * 2);
    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_for_save(&app, &mut vcx, false);
    assert_eq!(std::fs::read(&path).unwrap(), b"newer");
    assert_eq!(host.writes.load(Ordering::SeqCst), 2);
}

#[gpui_kit::test]
fn auto_save_close_protects_undo_while_the_buffer_appears_clean(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let (app, mut vcx, host, path, _streams) =
        open(cx, dir.path(), "close-undo.md", b"# Original\n");
    let release = host.pause_next_write();
    prepend_to_markdown(&app, &mut vcx);
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    vcx.dispatch_action(gpui_kit::component::input::Undo);
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_close_file(0, window, cx)
    });
    settle(&mut vcx);
    assert!(vcx.has_pending_prompt());
    vcx.simulate_prompt_answer(t(L10nKey::Cancel));
    release.send(()).unwrap();
    wait_for_save(&app, &mut vcx, true);
    advance(&mut vcx, AUTO_SAVE_DELAY);
    wait_for_save(&app, &mut vcx, false);
    assert_eq!(std::fs::read(&path).unwrap(), b"# Original\n");
}
