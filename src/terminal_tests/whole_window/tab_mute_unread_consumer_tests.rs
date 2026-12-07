// Whole-window GPUI consumer tests for #556: single-tab mute and manual unread.

#[gpui_kit::test]
fn muted_tab_suppresses_osc_7501_9_777_notifications_and_sounds_while_keeping_history(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::config::ActivityState;
    use lyrel_core::core::program_status::ProgramState;

    let _capture = crate::legacy_terminal::desktop_notification::capture_test_notifications();
    let _sounds = crate::legacy_terminal::desktop_notification::capture_test_sounds();
    let _ = command_notification_take();
    let _ = crate::legacy_terminal::desktop_notification::take_test_sounds();

    let daemon = GraphicsDaemonProcess::start();
    let pane = daemon.spawn();
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let notif_dir = tempfile::tempdir().unwrap();
    vcx.update(|_, cx| {
        crate::ui::notification_history::install(cx, notif_dir.path().join("notifications.json"));
        let cfg = cx.global_mut::<Config>();
        cfg.notify_on_command_finish = lyrel_core::core::config::NotifyMode::Always;
        cfg.terminal_notifications.osc_desktop = true;
        cfg.notify_threshold_secs = 3600;
        cfg.program_activity.waiting.desktop = true;
        cfg.program_activity.waiting.sound = true;
        cfg.program_activity.ended.desktop = true;
        cfg.program_activity.ended.sound = true;
    });
    lyrel_ui_base::i18n::set_locale("en");

    let view = program_consumer_attach(&daemon, pane, &app, &mut vcx);
    graphics_recovery_wait(cx, "pane receives cold baseline", |cx| {
        view.read_with(cx, |view, _| {
            view.with_program_status(|status| status.session_id().is_some())
        })
    });
    vcx.deactivate_window();
    let _ = command_notification_take();
    let _ = crate::legacy_terminal::desktop_notification::take_test_sounds();

    // Mute tab 0 via the MuteTab action.
    vcx.dispatch_action(lyrel_ui_base::actions::MuteTab);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-muted", 0usize)).is_some(),
            "muted tab should show sidebar mute indicator"
        );
    });

    // 1) OSC 7501 blocked (with both desktop and sound enabled): suppressed when muted,
    //    while program attention still records the unread blocked state.
    graphics_send_fixture(
        &view,
        cx,
        556001,
        b"\x1b]7501;state=blocked:id=task:kind=permission:app=builder:msg=TmVlZHMgcGVybWlzc2lvbg==\x07",
    );
    graphics_recovery_wait(cx, "pane observes muted blocked state", |cx| {
        view.read_with(cx, |view, _| {
            view.with_program_status(|status| {
                status
                    .representative()
                    .is_some_and(|r| r.state() == ProgramState::Blocked)
            })
        })
    });
    vcx.run_until_parked();
    assert!(
        command_notification_take().is_empty(),
        "muted tab must suppress OSC 7501 desktop notifications"
    );
    assert_eq!(
        crate::legacy_terminal::desktop_notification::take_test_sounds(),
        0,
        "muted tab must suppress OSC 7501 alert sounds"
    );
    assert_eq!(
        app.read_with(&vcx, |app, cx| app.program_unread_count(&app.tabs[0], cx)),
        1,
        "muting must not suppress program attention tracking"
    );

    // 2) OSC 9 and OSC 777: suppressed on desktop, retained in notification history.
    graphics_send_fixture(&view, cx, 556002, b"\x1b]9;muted-osc9-body\x07");
    graphics_send_fixture(
        &view,
        cx,
        556003,
        b"\x1b]777;notify;MutedTitle;muted-osc777-body\x07",
    );
    command_notification_pump(cx);
    assert!(
        command_notification_take().is_empty(),
        "muted tab must suppress OSC 9 and OSC 777 desktop notifications"
    );
    assert_eq!(
        crate::legacy_terminal::desktop_notification::take_test_sounds(),
        0,
        "muted tab must not play alert sounds"
    );
    let history_messages: Vec<String> = vcx.update(|_, cx| {
        crate::ui::notification_history::history(cx)
            .read(cx)
            .records()
            .map(|r| r.message.clone())
            .collect()
    });
    assert!(
        history_messages.iter().any(|m| m.contains("muted-osc9-body")),
        "OSC 9 must still be recorded in notification history: {history_messages:?}"
    );
    assert!(
        history_messages
            .iter()
            .any(|m| m.contains("muted-osc777-body")),
        "OSC 777 must still be recorded in notification history: {history_messages:?}"
    );

    // 3) Unmute tab 0 via MuteTab action and confirm fresh OSC 7501 / 9 / 777 deliver again.
    vcx.dispatch_action(lyrel_ui_base::actions::MuteTab);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-muted", 0usize)).is_none(),
            "unmuted tab should hide sidebar mute indicator"
        );
    });
    assert!(
        vcx.update(|_, cx| cx
            .global::<Config>()
            .program_activity
            .channels(ActivityState::Ended)
            .sound)
    );
    graphics_send_fixture(
        &view,
        cx,
        556004,
        b"\x1b]7501;state=done:id=task:app=builder:msg=RG9uZQ==\x07",
    );
    graphics_recovery_wait(cx, "pane observes unmuted done state", |cx| {
        view.read_with(cx, |view, _| {
            view.with_program_status(|status| {
                status
                    .representative()
                    .is_some_and(|r| r.state() == ProgramState::Done)
            })
        })
    });
    vcx.run_until_parked();
    let notes_7501 = command_notification_take();
    assert_eq!(
        notes_7501.len(),
        1,
        "unmuted tab should deliver OSC 7501 desktop notification: {notes_7501:?}"
    );
    assert_eq!(
        crate::legacy_terminal::desktop_notification::take_test_sounds(),
        1,
        "unmuted tab should play OSC 7501 alert sound"
    );

    graphics_send_fixture(&view, cx, 556005, b"\x1b]9;unmuted-osc9-body\x07");
    graphics_send_fixture(
        &view,
        cx,
        556006,
        b"\x1b]777;notify;UnmutedTitle;unmuted-osc777-body\x07",
    );
    command_notification_pump(cx);
    let notes_osc = command_notification_take();
    assert!(
        notes_osc.iter().any(|n| n.body.contains("unmuted-osc9-body")),
        "unmuted tab should deliver OSC 9: {notes_osc:?}"
    );
    assert!(
        notes_osc
            .iter()
            .any(|n| n.body.contains("unmuted-osc777-body")),
        "unmuted tab should deliver OSC 777: {notes_osc:?}"
    );
}

#[gpui_kit::test]
fn manual_unread_works_on_any_tab_clears_on_focus_and_stays_separate_from_program_attention(
    cx: &mut TestAppContext,
) {
    use crate::ui::program_attention::TerminalViewProgramSource as _;
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::program_status::ProgramState;

    let _capture = crate::legacy_terminal::desktop_notification::capture_test_notifications();
    let _sounds = crate::legacy_terminal::desktop_notification::capture_test_sounds();
    let daemon = GraphicsDaemonProcess::start();
    let pane0 = daemon.spawn();
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    lyrel_ui_base::i18n::set_locale("en");

    let view0 = program_consumer_attach(&daemon, pane0, &app, &mut vcx);
    graphics_recovery_wait(cx, "pane0 receives cold baseline", |cx| {
        view0.read_with(cx, |view, _| {
            view.with_program_status(|status| status.session_id().is_some())
        })
    });

    // Add a second plain tab so we can switch between tabs 0 and 1.
    let _stream1 = app.update_in(&mut vcx, |app, window, cx| {
        let (pane1, stream1) = quiet_test_pane(556901, window, cx);
        app.tabs
            .push(crate::ui::tab::Tab::new(crate::ui::pane::Pane::leaf(
                crate::ui::pane::PaneSlot::Ready(pane1),
            )));
        cx.notify();
        stream1
    });
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();

    // 1) Mark active plain shell tab 0 unread via MarkTabUnread action.
    vcx.dispatch_action(lyrel_ui_base::actions::MarkTabUnread);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_none(),
            "focused active tab must not show the unfocused manual unread marker"
        );
    });

    // Switch away to tab 1: tab 0 is now unfocused and displays its sidebar marker.
    vcx.dispatch_action(lyrel_ui_base::actions::SelectNextTab);
    vcx.run_until_parked();
    assert_eq!(app.read_with(&vcx, |app, _| app.tabs.active_index()), 1);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_some(),
            "unfocused manually-unread tab must display its sidebar marker"
        );
    });

    // Switch back to tab 0: manual unread clears automatically on focus.
    vcx.dispatch_action(lyrel_ui_base::actions::SelectPrevTab);
    vcx.run_until_parked();
    assert_eq!(app.read_with(&vcx, |app, _| app.tabs.active_index()), 0);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_none(),
            "focusing a tab must clear its manual unread marker"
        );
    });
    // Switching away again must NOT bring the cleared marker back.
    vcx.dispatch_action(lyrel_ui_base::actions::SelectNextTab);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_none(),
            "cleared manual unread must stay cleared after leaving the tab"
        );
    });

    // 2) Program attention and manual unread stay strictly separate.
    //    Tab 0 is currently unfocused; send OSC 7501 blocked to tab 0.
    graphics_send_fixture(
        &view0,
        cx,
        556101,
        b"\x1b]7501;state=blocked:id=task:kind=permission:app=builder:msg=TmVlZHMgcGVybWlzc2lvbg==\x07",
    );
    graphics_recovery_wait(cx, "pane0 observes blocked state", |cx| {
        view0.read_with(cx, |view, _| {
            view.with_program_status(|status| {
                status
                    .representative()
                    .is_some_and(|r| r.state() == ProgramState::Blocked)
            })
        })
    });
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |app, cx| app.program_unread_count(&app.tabs[0], cx)),
        1,
        "program attention should record unread blocked state"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_none(),
            "program attention must not set manual unread"
        );
    });

    // Mark unfocused tab 0 manually unread: both states coexist.
    app.update_in(&mut vcx, |app, _, cx| app.mark_tab_unread(0, cx));
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |app, cx| app.program_unread_count(&app.tabs[0], cx)),
        1,
        "marking tab manually unread must not clear program attention"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_some(),
            "manual unread marker should show alongside program attention"
        );
    });

    // Acknowledging program attention must not clear manual unread.
    let source0 = view0.read_with(&vcx, |view, _| view.program_source());
    app.update_in(&mut vcx, |app, _, cx| {
        assert!(app.program_attention.acknowledge(source0));
        cx.notify();
    });
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |app, cx| app.program_unread_count(&app.tabs[0], cx)),
        0
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_some(),
            "clearing program attention must not clear manual unread"
        );
    });

    // Trigger a new program attention update while window is inactive, then
    // activate tab 0: manual unread clears without clearing program attention.
    vcx.deactivate_window();
    graphics_send_fixture(
        &view0,
        cx,
        556102,
        b"\x1b]7501;state=blocked:id=task:kind=question:app=builder\x07",
    );
    graphics_recovery_wait(cx, "pane0 observes new blocked kind", |cx| {
        app.read_with(cx, |app, cx| app.program_unread_count(&app.tabs[0], cx) == 1)
    });
    vcx.dispatch_action(lyrel_ui_base::actions::SelectPrevTab);
    vcx.run_until_parked();
    assert_eq!(app.read_with(&vcx, |app, _| app.tabs.active_index()), 0);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("sidebar-manual-unread", 0usize)).is_none(),
            "activating tab 0 must clear manual unread"
        );
    });
    assert_eq!(
        app.read_with(&vcx, |app, cx| app.program_unread_count(&app.tabs[0], cx)),
        1,
        "clearing manual unread on tab activation must not clear program attention"
    );
}

#[gpui_kit::test]
fn mute_and_mark_unread_are_exposed_in_command_palette_and_keymap(cx: &mut TestAppContext) {
    use crate::ui::search::{ChromeState, CommandKind, Item};
    use lyrel_core::core::config::KeybindingOverride;

    let (_app, mut vcx) = crate::ui::app::test_window::harness(cx);
    for locale in ["en", "zh-CN"] {
        lyrel_ui_base::i18n::set_locale(locale);
        let items = Item::actions(ChromeState {
            rail_collapsed: false,
            right_panel_visible: false,
            document_filled: false,
            remote_server: None,
        });
        for kind in [CommandKind::MuteTab, CommandKind::MarkTabUnread] {
            let item = items
                .iter()
                .find(|item| item.kind == kind)
                .unwrap_or_else(|| panic!("{kind:?} missing from command palette"));
            assert!(
                !item.title.trim().is_empty(),
                "{kind:?} has empty title in {locale}"
            );
        }
    }

    let defaults = crate::ui::keymap::default_bindings();
    for (action, chord) in [
        ("MuteTab", "ctrl-alt-m"),
        ("MarkTabUnread", "ctrl-alt-u"),
    ] {
        assert!(
            defaults.iter().any(|(name, _)| *name == action),
            "{action} missing from default_bindings"
        );
        let (_group, label) = crate::ui::keymap::action_entry(action);
        assert!(
            !label.trim().is_empty(),
            "{action} has empty keymap label"
        );
        vcx.update(|_, cx| {
            cx.global_mut::<Config>()
                .keybindings
                .insert(action.to_string(), KeybindingOverride::Add(chord.into()));
            crate::ui::keymap::rebind(cx);
            assert_eq!(
                crate::ui::keymap::effective_key(action, cx).as_deref(),
                Some(chord),
                "{action} must be bindable in keymap"
            );
        });
    }
}
