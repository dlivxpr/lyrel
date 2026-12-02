use super::super::super::test_host::{FileHost, canonical_tempdir};
use super::*;
use lyrel_document::text::{EditorConfig, TextFormat};
use std::sync::atomic::Ordering;

#[gpui_kit::test]
fn native_untitled_save_as_suggests_markdown_and_keeps_its_document(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("chosen.MDX");
    let host = FileHost::new(HostId(729));
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    let document = app.update_in(&mut vcx, |app, window, cx| {
        let tab = app.tabs[0].id();
        let id = app.editor.update(cx, |editor, cx| {
            let n = editor.buffers.next_untitled();
            editor.new_buffer(
                host.clone(),
                PathBuf::new(),
                Some(n),
                BufferKind::Markdown,
                "# Author text\n".into(),
                TextFormat::default(),
                EditorConfig::default(),
                lyrel_document::text::detect_indent("", "markdown"),
                None,
                window,
                cx,
            )
        });
        app.editor_show_in_tab(tab, id, true, window, cx);
        let file = app.active_buffer(cx).unwrap();
        assert!(file.path.as_os_str().is_empty());
        let document = file
            .input
            .markdown()
            .unwrap()
            .read(cx)
            .document()
            .entity_id();
        app.editor_save_as(id, window, cx);
        document
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let bar = app
            .editor
            .read(cx)
            .bar
            .as_ref()
            .expect("remote Save As bar");
        assert!(bar.input_value(cx).ends_with(".md"));
        assert!(app.active_buffer(cx).unwrap().path.as_os_str().is_empty());
    });
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input(&target.display().to_string(), cx);
        window.press("enter", cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .is_some_and(|file| file.path == target && !file.saving && file.untitled.is_none())
        })
    });
    app.read_with(&vcx, |app, cx| {
        let file = app.active_buffer(cx).unwrap();
        assert_eq!(file.host.id(), HostId(729));
        assert_eq!(file.language(), "markdown");
        let view = file.input.markdown().unwrap().read(cx);
        assert_eq!(view.document().entity_id(), document);
        assert!(
            !view.is_live(),
            "Save As MDX keeps history but enforces source-only presentation"
        );
        assert!(!file.dirty);
    });
    assert_eq!(std::fs::read(&target).unwrap(), b"# Author text\n");
    assert_eq!(host.writes.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn markdown_save_as_text_reload_keeps_exact_source_codec(cx: &mut TestAppContext) {
    cross_extension_reload_scenario(cx, true);
}

#[gpui_kit::test]
fn text_save_as_markdown_reload_keeps_normalized_editor_codec(cx: &mut TestAppContext) {
    cross_extension_reload_scenario(cx, false);
}

fn cross_extension_reload_scenario(cx: &mut TestAppContext, markdown: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(if markdown {
        "original.md"
    } else {
        "original.txt"
    });
    let target = dir.path().join(if markdown {
        "renamed.txt"
    } else {
        "renamed.md"
    });
    std::fs::write(&path, "initial\n").unwrap();
    let host = FileHost::new(HostId(730));
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_open_on_host(host.clone(), &path, window, cx)
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| app.active_buffer(cx).is_some())
    });
    vcx.dispatch_action(EditorSaveAs);
    settle(&mut vcx);
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input(&target.display().to_string(), cx);
        window.press("enter", cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .is_some_and(|file| file.path == target && !file.saving)
        })
    });
    std::fs::write(&target, b"external\r\nsecond\nthird\r\nfourth").unwrap();
    app.update_in(&mut vcx, |app, window, cx| {
        let id = app.active_buffer(cx).unwrap().id();
        app.editor_reload_from_disk(id, window, cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .unwrap()
                .input
                .text()
                .unwrap()
                .read(cx)
                .text()
                .to_string()
                .starts_with("external")
        })
    });
    app.read_with(&vcx, |app, cx| {
        let input = &app.active_buffer(cx).unwrap().input;
        assert_eq!(input.markdown().is_some(), markdown);
        assert_eq!(
            input.text().unwrap().read(cx).text().to_string(),
            "external\nsecond\nthird\nfourth"
        );
        if let Some(view) = input.markdown() {
            assert_eq!(
                view.read(cx).document().read(cx).encode().unwrap(),
                b"external\r\nsecond\nthird\r\nfourth"
            );
        }
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.press("secondary-home", cx);
        window.input("!", cx);
    });
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_save_active(window, cx)
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .is_some_and(|file| !file.dirty && !file.saving)
        })
    });
    assert_eq!(
        std::fs::read(&target).unwrap(),
        if markdown {
            b"!external\r\nsecond\nthird\r\nfourth".as_slice()
        } else {
            b"!external\r\nsecond\r\nthird\r\nfourth".as_slice()
        }
    );
}

#[gpui_kit::test]
fn in_flight_save_closes_only_its_original_tab_after_focus_changes(cx: &mut TestAppContext) {
    in_flight_save_scenario(cx, false);
}

#[gpui_kit::test]
fn markdown_in_flight_save_closes_only_original_tab(cx: &mut TestAppContext) {
    in_flight_save_scenario(cx, true);
}

fn in_flight_save_scenario(cx: &mut TestAppContext, markdown: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(if markdown {
        "in-flight.md"
    } else {
        "in-flight.txt"
    });
    std::fs::write(&path, "before").unwrap();
    let host = FileHost::new(HostId(700));
    let release = host.pause_next_write();
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_open_on_host(host.clone(), &path, window, cx)
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| app.active_buffer(cx).is_some())
    });
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input("saved original", cx);
    });
    settle(&mut vcx);
    let original = app.read_with(&vcx, |app, _| app.tabs[0].id());
    let survivor = app.read_with(&vcx, |app, _| app.tabs[1].id());
    app.update_in(&mut vcx, |app, window, cx| app.close_tab(0, window, cx));
    settle(&mut vcx);
    vcx.simulate_prompt_answer(t(L10nKey::Save));
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    app.update_in(&mut vcx, |app, window, cx| app.activate(1, window, cx));
    let replacement = new_edited_file(&app, &mut vcx);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "before");
    release.send(()).unwrap();
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, _| {
            app.tabs.iter().all(|tab| tab.id() != original)
        })
    });
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].id(), survivor);
        assert_eq!(app.tab_code().unwrap().active_id(), Some(replacement));
        assert!(app.active_buffer(cx).unwrap().dirty);
    });
    assert_eq!(std::fs::read_to_string(path).unwrap(), "saved original");
}

#[gpui_kit::test]
fn remote_save_as_bar_keeps_its_host_and_local_shared_path_independent(cx: &mut TestAppContext) {
    remote_save_as_scenario(cx, false);
}

#[gpui_kit::test]
fn markdown_remote_save_as_and_later_saves_remain_on_original_host(cx: &mut TestAppContext) {
    remote_save_as_scenario(cx, true);
}

fn remote_save_as_scenario(cx: &mut TestAppContext, markdown: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(if markdown {
        "same-name.md"
    } else {
        "same-name.txt"
    });
    let target = dir.path().join(if markdown {
        "remote-save-as.md"
    } else {
        "remote-save-as.txt"
    });
    std::fs::write(&path, "unchanged local").unwrap();
    let host = FileHost::new(HostId(701));
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_file_in_editor(&path, window, cx)
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| app.active_buffer(cx).is_some())
    });
    let local = app.read_with(&vcx, |app, _| app.tab_code().unwrap().active_id().unwrap());
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_open_on_host(host.clone(), &path, window, cx)
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.editor_active_location(cx)
                .is_some_and(|(host, _)| host == HostId(701))
        })
    });
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input("remote edits", cx);
    });
    settle(&mut vcx);
    vcx.dispatch_action(EditorSaveAs);
    settle(&mut vcx);
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input(&target.display().to_string(), cx);
        window.press("enter", cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .is_some_and(|file| file.path == target && !file.dirty && !file.saving)
        })
    });
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.active_buffer(cx).unwrap().host.id(), HostId(701));
        assert_eq!(
            app.editor
                .read(cx)
                .buffers
                .get(local)
                .unwrap()
                .input
                .text()
                .unwrap()
                .read(cx)
                .text()
                .to_string(),
            "unchanged local"
        );
    });
    assert_eq!(std::fs::read_to_string(path).unwrap(), "unchanged local");
    assert_eq!(std::fs::read_to_string(target).unwrap(), "remote edits");
    assert_eq!(host.writes.load(Ordering::SeqCst), 1);
    vcx.update(|window, cx| window.input("!", cx));
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_save_active(window, cx)
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            !app.active_buffer(cx).unwrap().dirty && !app.active_buffer(cx).unwrap().saving
        })
    });
    assert_eq!(host.writes.load(Ordering::SeqCst), 2);
    app.read_with(&vcx, |app, cx| {
        assert!(
            app.editor
                .read(cx)
                .local_file(app.active_buffer(cx).unwrap().id())
                .is_none()
        )
    });
}

#[gpui_kit::test]
fn a_delayed_save_cannot_close_a_replacement_editor_group(cx: &mut TestAppContext) {
    replacement_group_scenario(cx, false);
}

#[gpui_kit::test]
fn markdown_delayed_save_cannot_close_replacement_editor_group(cx: &mut TestAppContext) {
    replacement_group_scenario(cx, true);
}

fn replacement_group_scenario(cx: &mut TestAppContext, markdown: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::ui::code_editor::tests::test_real_dir(dir.path());
    let left_path = root.join(if markdown { "left.md" } else { "left.txt" });
    let path = root.join(if markdown { "saved.md" } else { "saved.txt" });
    std::fs::write(&left_path, "left").unwrap();
    std::fs::write(&path, "before").unwrap();
    let host = FileHost::new(HostId(702));
    let release = host.pause_next_write();
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_file_in_editor(&left_path, window, cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| app.active_buffer(cx).is_some())
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_split(window, cx);
        app.editor_open_on_host(host.clone(), &path, window, cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx).is_some_and(|file| file.path == path)
        })
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_close_file(0, window, cx);
    });
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input("saved original", cx);
    });
    settle(&mut vcx);
    let id = app.read_with(&vcx, |app, _| app.tab_code().unwrap().active_id().unwrap());
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_close_file(0, window, cx);
    });
    settle(&mut vcx);
    vcx.simulate_prompt_answer(t(L10nKey::Save));
    wait_until(&mut vcx, |_| host.entered.load(Ordering::SeqCst));
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_focus_group(true, window, cx);
        app.editor_open_on_host(host.clone(), &path, window, cx);
        app.editor_focus_group(false, window, cx);
        app.editor_close_file(0, window, cx);
        assert!(!app.tab_code().unwrap().is_split());
        app.editor_split(window, cx);
        assert_eq!(app.tab_code().unwrap().views_of(id), 2);
    });
    release.send(()).unwrap();
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.editor
                .read(cx)
                .buffers
                .get(id)
                .is_some_and(|file| !file.saving)
        })
    });
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.tab_code().unwrap().views_of(id), 2);
        assert_eq!(
            app.editor
                .read(cx)
                .buffers
                .get(id)
                .unwrap()
                .input
                .text()
                .unwrap()
                .read(cx)
                .text()
                .to_string(),
            "saved original"
        );
    });
    assert_eq!(std::fs::read_to_string(path).unwrap(), "saved original");
}

#[gpui_kit::test]
fn markdown_remote_save_as_rejects_identity_changed_while_bar_was_open(cx: &mut TestAppContext) {
    let dir = canonical_tempdir();
    let path = dir.path().join("original.md");
    let moved = dir.path().join("moved.md");
    let target = dir.path().join("stale-target.md");
    std::fs::write(&path, "original").unwrap();
    let host = FileHost::new(HostId(703));
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    app.update_in(&mut vcx, |app, window, cx| {
        app.editor_open_on_host(host.clone(), &path, window, cx)
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| app.active_buffer(cx).is_some())
    });
    vcx.dispatch_action(EditorSaveAs);
    settle(&mut vcx);
    std::fs::rename(&path, &moved).unwrap();
    app.update_in(&mut vcx, |app, _, cx| {
        app.editor_path_moved(HostId(703), &path, &moved, cx)
    });
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.input(&target.display().to_string(), cx);
        window.press("enter", cx);
    });
    settle(&mut vcx);
    assert!(!target.exists());
    assert_eq!(host.writes.load(Ordering::SeqCst), 0);
    app.read_with(&vcx, |app, cx| {
        let file = app.active_buffer(cx).unwrap();
        assert_eq!(file.path, moved);
        assert_eq!(file.host.id(), HostId(703));
        assert_eq!(
            file.input.text().unwrap().read(cx).text().to_string(),
            "original"
        );
    });
}

#[gpui_kit::test]
fn remote_save_as_validates_empty_and_relative_paths_and_browses_remote_dirs(
    cx: &mut TestAppContext,
) {
    let dir = canonical_tempdir();
    let dest = dir.path().join("dest");
    std::fs::create_dir(&dest).unwrap();
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "remote body").unwrap();
    let host = FileHost::new(HostId(704));
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    app.update_in(&mut vcx, |app, window, cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, host.clone());
        app.editor_open_on_host(host.clone(), &path, window, cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| app.active_buffer(cx).is_some())
    });

    vcx.dispatch_action(EditorSaveAs);
    settle(&mut vcx);

    // Submitting an empty path shows inline validation feedback instead of silently ignoring Enter.
    vcx.update(|window, cx| {
        window.press("secondary-a", cx);
        window.press("backspace", cx);
        window.press("enter", cx);
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let editor = app.editor.read(cx);
        assert!(editor.has_bar(), "bar stays open on empty path");
        assert_eq!(
            editor.bar_error(),
            Some(lyrel_ui_base::i18n::t(
                lyrel_ui_base::i18n::L10nKey::EditorSaveAsEmptyPath
            ))
        );
    });

    // Submitting a relative path shows inline validation feedback.
    vcx.update(|window, cx| {
        window.input("relative/note.txt", cx);
        window.press("enter", cx);
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        let editor = app.editor.read(cx);
        assert!(editor.has_bar(), "bar stays open on relative path");
        assert_eq!(
            editor.bar_error(),
            Some(lyrel_ui_base::i18n::t(
                lyrel_ui_base::i18n::L10nKey::EditorSaveAsRelativePath
            ))
        );
    });

    // Browsing opens the shared remote directory browser on the buffer's host.
    app.update_in(&mut vcx, |app, _window, cx| {
        app.editor
            .update(cx, |editor, cx| editor.browse_save_as_directory(cx));
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, _| {
            app.remote_dir_browser
                .as_ref()
                .is_some_and(|b| b.browser.ready())
        })
    });
    app.update_in(&mut vcx, |app, window, cx| {
        let browser = &app.remote_dir_browser.as_ref().unwrap().browser;
        assert_eq!(browser.host, HostId(704));
        app.browse_remote_dir(dest.clone(), window, cx);
    });
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, _| {
            app.remote_dir_browser
                .as_ref()
                .is_some_and(|b| b.browser.ready() && b.browser.current == dest)
        })
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.confirm_remote_dir_browser(window, cx);
    });
    settle(&mut vcx);

    use lyrel_core::host::Host as _;
    let expected_target = host.join(&dest, "note.txt");
    app.read_with(&vcx, |app, cx| {
        let editor = app.editor.read(cx);
        assert!(editor.has_bar(), "Save As bar stays open for confirmation");
        assert!(
            editor.bar_error().is_none(),
            "picking a directory clears the validation error"
        );
        assert_eq!(
            editor.bar.as_ref().unwrap().input_value(cx),
            expected_target.to_string_lossy()
        );
    });

    // Pressing Enter now saves explicitly to the browsed remote target.
    vcx.update(|window, cx| window.press("enter", cx));
    wait_until(&mut vcx, |vcx| {
        app.read_with(vcx, |app, cx| {
            app.active_buffer(cx)
                .is_some_and(|file| file.path == expected_target && !file.dirty && !file.saving)
        })
    });
    assert_eq!(
        std::fs::read_to_string(&expected_target).unwrap(),
        "remote body"
    );
}
