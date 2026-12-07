use super::*;
use crate::ui::app::test_window::{harness, harness_with_tabs};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use lyrel_core::core::pane_sidecar::PaneOwner;
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_ui_base::session::WorkspaceId;

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
    });
    cx.run_until_parked();
}

fn isolated(cx: &mut VisualTestContext) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    cx.update(|_, cx| install(cx, dir.path().join("notifications.json")));
    dir
}

fn messages(cx: &VisualTestContext) -> Vec<String> {
    cx.read(|cx| {
        history(cx)
            .read(cx)
            .records()
            .map(|record| record.message().to_string())
            .collect()
    })
}

fn restart(cx: &mut VisualTestContext, dir: &tempfile::TempDir) {
    cx.update(|_, cx| {
        history(cx).read(cx).flush();
        install(cx, dir.path().join("notifications.json"));
    });
}

#[gpui_kit::test]
fn all_toast_severities_are_received_with_content_and_persisted_unread(cx: &mut TestAppContext) {
    let (_, mut window) = harness(cx);
    let dir = isolated(&mut window);
    window.update(|window, cx| {
        window.notify_app(Notification::success("saved").title("project"), cx);
        window.notify_app(Notification::info("connected"), cx);
        window.notify_app(Notification::warning("disk low"), cx);
        window.notify_app(Notification::error("permission denied"), cx);
    });
    settle(&mut window);
    window.read(|cx| {
        let inbox = history(cx).read(cx);
        let received: Vec<_> = inbox
            .records()
            .map(|r| (r.severity(), r.message(), r.is_unread()))
            .collect();
        assert_eq!(
            received,
            vec![
                (Severity::Success, "project — saved", true),
                (Severity::Info, "connected", true),
                (Severity::Warning, "disk low", true),
                (Severity::Error, "permission denied", true),
            ]
        );
        assert!(inbox.records().all(|r| r.timestamp() > 1_700_000_000));
    });
    restart(&mut window, &dir);
    assert_eq!(
        messages(&window),
        [
            "project — saved",
            "connected",
            "disk low",
            "permission denied"
        ]
    );
    assert_eq!(window.read(|cx| history(cx).read(cx).unread_count()), 4);
}

#[gpui_kit::test]
fn empty_attention_keyboard_result_is_readable_and_copyable_in_history(cx: &mut TestAppContext) {
    let (app, mut window, _streams) = harness_with_tabs(cx, 1);
    let dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    let weak = app.downgrade();
    app.update_in(&mut window, |app, window, cx| {
        crate::ui::windows::WindowRegistry::init(cx);
        crate::ui::windows::WindowRegistry::register(
            cx,
            app.workspace,
            window.window_handle(),
            weak,
        );
        let focus = app.tabs[0].pane.terminals()[0]
            .read(cx)
            .focus_handle
            .clone();
        focus.focus(window, cx);
    });
    settle(&mut window);
    window.simulate_keystrokes("secondary-shift-u");
    settle(&mut window);
    assert_eq!(
        messages(&window),
        [t(L10nKey::AppNoAgentNeedsAttention).to_string()]
    );
    assert_eq!(window.read(|cx| history(cx).read(cx).unread_count()), 1);
    restart(&mut window, &dir);
    let id = window.read(|cx| history(cx).read(cx).records().next().unwrap().id());
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    assert_eq!(
        window.read(|cx| history(cx).read(cx).unread_count()),
        1,
        "opening the bell preserves unread state"
    );
    window.update(|window, cx| window.click(format!("notification-detail-{id}"), cx));
    settle(&mut window);
    assert_eq!(
        window.read(|cx| history(cx).read(cx).unread_count()),
        0,
        "opening the details acknowledges that record"
    );
    window.update(|window, cx| {
        assert!(window.find("notification-detail-message").visible());
        window.click("notification-detail-copy", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(t(L10nKey::AppNoAgentNeedsAttention))
        );
    });
}

#[gpui_kit::test]
fn two_windows_share_workspaces_read_state_clear_and_reopen(cx: &mut TestAppContext) {
    let (first_app, mut first) = harness(cx);
    let dir = isolated(&mut first);
    let (second_app, mut second) = harness(cx);
    let first_workspace = first_app.read_with(&first, |app, _| app.workspace);
    let second_workspace = second_app.read_with(&second, |app, _| app.workspace);
    assert_ne!(first_workspace, second_workspace);
    first.update(|window, cx| window.notify_app("first workspace", cx));
    second.update(|window, cx| window.notify_app("second workspace", cx));
    settle(&mut first);
    settle(&mut second);
    assert_eq!(messages(&first), ["first workspace", "second workspace"]);
    assert_eq!(messages(&second), ["first workspace", "second workspace"]);
    first.read(|cx| {
        let sources: Vec<_> = history(cx)
            .read(cx)
            .records()
            .map(|r| r.source().unwrap().workspace)
            .collect();
        assert_eq!(sources, [first_workspace, second_workspace]);
    });
    first.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut first);
    assert_eq!(
        second.read(|cx| history(cx).read(cx).unread_count()),
        2,
        "opening the bell in one window leaves unread history in both"
    );
    first.update(|window, cx| window.click("notification-mark-all-read", cx));
    settle(&mut first);
    assert_eq!(second.read(|cx| history(cx).read(cx).unread_count()), 0);
    restart(&mut second, &dir);
    assert_eq!(second.read(|cx| history(cx).read(cx).unread_count()), 0);
    // A new event after reading is unread in both windows.
    second.update(|window, cx| window.notify_app("later", cx));
    settle(&mut second);
    assert_eq!(first.read(|cx| history(cx).read(cx).unread_count()), 1);
    first.update(|window, cx| window.click("notification-clear-history", cx));
    settle(&mut first);
    assert!(messages(&second).is_empty());
    assert_eq!(second.read(|cx| history(cx).read(cx).unread_count()), 0);
    // Clear has no confirmation and generates no success notification.
    first.update(|window, _| assert!(window.find("notification-inbox-empty").visible()));
    restart(&mut second, &dir);
    assert!(messages(&second).is_empty());
    first.simulate_keystrokes("escape");
    settle(&mut first);
}

#[gpui_kit::test]
fn newest_five_hundred_survive_overflow_clear_then_append_and_restart(cx: &mut TestAppContext) {
    let (_, mut window) = harness(cx);
    let dir = isolated(&mut window);
    window.update(|window, cx| {
        // This test exercises history, not toast placement; keep fixture
        // toasts away from the bottom-right notification trigger.
        for n in 1..=500 {
            window.notify_app(
                Notification::info(format!("event {n}")).placement(gpui_kit::Anchor::TopLeft),
                cx,
            );
        }
    });
    settle(&mut window);
    let retained = messages(&window);
    assert_eq!(retained.len(), 500);
    assert_eq!(retained.first().unwrap(), "event 1");
    assert_eq!(retained.last().unwrap(), "event 500");
    window.update(|window, cx| {
        window.notify_app(
            Notification::info("event 501").placement(gpui_kit::Anchor::TopLeft),
            cx,
        )
    });
    settle(&mut window);
    let retained = messages(&window);
    assert_eq!(retained.len(), 500);
    assert_eq!(retained.first().unwrap(), "event 2");
    assert_eq!(retained.last().unwrap(), "event 501");
    restart(&mut window, &dir);
    assert_eq!(messages(&window), retained);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, cx| {
        window.click("notification-clear-history", cx);
        window.notify_app("after clear", cx);
    });
    settle(&mut window);
    restart(&mut window, &dir);
    assert_eq!(messages(&window), ["after clear"]);
    assert_eq!(window.read(|cx| history(cx).read(cx).unread_count()), 1);
}

#[gpui_kit::test]
fn clearing_an_empty_inbox_is_immediate_and_does_not_disable_later_events(cx: &mut TestAppContext) {
    let (_, mut window) = harness(cx);
    let dir = isolated(&mut window);
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, cx| {
        assert!(window.find("notification-inbox-empty").visible());
        window.click("notification-clear-history", cx);
    });
    settle(&mut window);
    restart(&mut window, &dir);
    assert!(messages(&window).is_empty());
    window.update(|window, cx| window.notify_app(Notification::warning("real later event"), cx));
    settle(&mut window);
    restart(&mut window, &dir);
    assert_eq!(messages(&window), ["real later event"]);
}

#[gpui_kit::test]
fn retained_source_navigates_but_removed_source_never_recreates_a_session(cx: &mut TestAppContext) {
    let (app, mut window, _streams) = harness_with_tabs(cx, 2);
    let _dir = isolated(&mut window);
    app.update_in(&mut window, |app, window, cx| {
        let source = app.notification_source(window, cx);
        window.notify_app(Notification::info("from first tab").source(source), cx);
        app.tabs.select(1);
        cx.notify();
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    let record = window.read(|cx| history(cx).read(cx).records().next().unwrap().clone());
    window.update(|window, cx| window.click(format!("notification-source-{}", record.id()), cx));
    settle(&mut window);
    assert_eq!(app.read_with(&window, |app, _| app.tabs.active_index()), 0);
    app.update_in(&mut window, |app, _, cx| {
        app.tabs.remove(0);
        app.tabs.select(0);
        cx.notify();
    });
    settle(&mut window);
    window.update(|window, cx| {
        assert!(!source_exists(record.source().unwrap(), window, cx));
        assert!(!navigate(record.source().unwrap(), window, cx));
    });
    assert_eq!(app.read_with(&window, |app, _| app.tabs.len()), 1);
    assert_eq!(messages(&window), ["from first tab"]);
    assert_eq!(
        window.read(|cx| history(cx)
            .read(cx)
            .records()
            .next()
            .unwrap()
            .source()
            .cloned()),
        record.source().cloned()
    );
}

#[gpui_kit::test]
fn a_fresh_application_restores_received_records_read_state_and_clear(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut first_context = cx.new_app();
        let (app, mut first) = harness(&mut first_context);
        first.update(|window, cx| {
            install(cx, dir.path().join("notifications.json"));
            window.notify_app(Notification::error("received before GUI exit"), cx);
        });
        settle(&mut first);
        first.read(|cx| history(cx).read(cx).flush());
        drop(first);
        drop(app);
        first_context.quit();
    }
    {
        let mut reopened_context = cx.new_app();
        let (app, mut reopened) = harness(&mut reopened_context);
        reopened.update(|_, cx| install(cx, dir.path().join("notifications.json")));
        assert_eq!(messages(&reopened), ["received before GUI exit"]);
        assert_eq!(reopened.read(|cx| history(cx).read(cx).unread_count()), 1);
        settle(&mut reopened);
        reopened.update(|window, cx| window.click("status-notifications", cx));
        settle(&mut reopened);
        assert_eq!(
            reopened.read(|cx| history(cx).read(cx).unread_count()),
            1,
            "reopening the bell preserves restored unread state"
        );
        reopened.update(|window, cx| window.click("notification-mark-all-read", cx));
        settle(&mut reopened);
        assert_eq!(reopened.read(|cx| history(cx).read(cx).unread_count()), 0);
        reopened.read(|cx| history(cx).read(cx).flush());
        drop(reopened);
        drop(app);
        reopened_context.quit();
    }
    let (_, mut final_window) = harness(cx);
    final_window.update(|_, cx| install(cx, dir.path().join("notifications.json")));
    assert_eq!(messages(&final_window), ["received before GUI exit"]);
    assert_eq!(
        final_window.read(|cx| history(cx).read(cx).unread_count()),
        0
    );
    settle(&mut final_window);
    final_window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut final_window);
    final_window.update(|window, cx| window.click("notification-clear-history", cx));
    settle(&mut final_window);
    final_window.read(|cx| history(cx).read(cx).flush());
    let mut after_clear_context = cx.new_app();
    let (_, mut after_clear) = harness(&mut after_clear_context);
    after_clear.update(|_, cx| install(cx, dir.path().join("notifications.json")));
    assert!(messages(&after_clear).is_empty());
    assert_eq!(
        after_clear.read(|cx| history(cx).read(cx).unread_count()),
        0
    );
}

#[gpui_kit::test]
fn a_settings_window_error_uses_the_same_inbox_and_preserves_its_workspace_source(
    cx: &mut TestAppContext,
) {
    let (app, mut main) = harness(cx);
    let _dir = isolated(&mut main);
    app.update_in(&mut main, |app, window, cx| {
        app.open_settings_window_then(window, cx, None);
    });
    settle(&mut main);
    let settings = app.read_with(&main, |app, _| app.settings_window.unwrap().0);
    cx.update_window(settings, |_, window, cx| {
        lyrel_ui_base::host_ops::HostOps::notify_err(
            window,
            cx,
            "settings save failed",
            &std::io::Error::new(std::io::ErrorKind::PermissionDenied, "settings fixture"),
        );
    })
    .unwrap();
    settle(&mut main);
    let workspace = app.read_with(&main, |app, _| app.workspace);
    main.read(|cx| {
        let inbox = history(cx).read(cx);
        let record = inbox.records().next().unwrap();
        assert_eq!(record.severity(), Severity::Error);
        assert!(record.message().contains("settings save failed"));
        assert_eq!(record.source().unwrap().workspace, workspace);
        assert_eq!(inbox.unread_count(), 1);
    });
}

#[gpui_kit::test]
fn source_navigation_selects_the_other_window_without_touching_its_other_tabs(
    cx: &mut TestAppContext,
) {
    let (first_app, mut first, _first_streams) = harness_with_tabs(cx, 2);
    let _dir = isolated(&mut first);
    let (second_app, mut second, _second_streams) = harness_with_tabs(cx, 2);
    first.update(|window, cx| {
        crate::ui::windows::WindowRegistry::init(cx);
        let workspace = first_app.read(cx).workspace;
        crate::ui::windows::WindowRegistry::register(
            cx,
            workspace,
            window.window_handle(),
            first_app.downgrade(),
        );
    });
    second.update(|window, cx| {
        let workspace = second_app.read(cx).workspace;
        crate::ui::windows::WindowRegistry::register(
            cx,
            workspace,
            window.window_handle(),
            second_app.downgrade(),
        );
    });
    second_app.update_in(&mut second, |app, window, cx| {
        let source = app.notification_source(window, cx);
        window.notify_app(
            Notification::info("other workspace first pane").source(source),
            cx,
        );
        app.tabs.select(1);
        cx.notify();
    });
    settle(&mut first);
    settle(&mut second);
    first.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut first);
    let id = first.read(|cx| history(cx).read(cx).records().next().unwrap().id());
    first.update(|window, cx| window.click(format!("notification-source-{id}"), cx));
    settle(&mut first);
    settle(&mut second);
    assert_eq!(
        second_app.read_with(&second, |app, _| app.tabs.active_index()),
        0
    );
    assert_eq!(second_app.read_with(&second, |app, _| app.tabs.len()), 2);
    assert_eq!(first_app.read_with(&first, |app, _| app.tabs.len()), 2);
    assert_eq!(messages(&second), ["other workspace first pane"]);
}

#[gpui_kit::test]
fn parked_source_opens_its_preview_without_restoring_or_focusing_the_hidden_shell(
    cx: &mut TestAppContext,
) {
    let (app, mut window, _streams) = harness_with_tabs(cx, 2);
    let _dir = isolated(&mut window);
    window.update(|_, cx| cx.set_reduce_motion(true));
    let pane = app.update_in(&mut window, |app, window, cx| {
        let pane = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&pane.focus_handle(cx), cx);
        let source = app.notification_source(window, cx);
        window.notify_app(
            Notification::info("parked task completed").source(source),
            cx,
        );
        pane
    });
    window.dispatch_action(lyrel_ui_base::actions::ParkPane);
    settle(&mut window);
    app.update_in(&mut window, |app, _, cx| {
        app.tabs.select(1);
        cx.notify();
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    let id = window.read(|cx| history(cx).read(cx).records().next().unwrap().id());
    window.update(|window, cx| window.click(format!("notification-source-{id}"), cx));
    settle(&mut window);
    app.update_in(&mut window, |app, window, cx| {
        assert_eq!(app.tabs.active_index(), 0);
        assert!(app.tabs[0].is_parked_slot(&pane, cx));
        assert!(!pane.contains_focused(window, cx));
    });
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("parked-preview").visible());
        window.press("enter", cx);
    });
    settle(&mut window);
    app.update_in(&mut window, |app, window, cx| {
        assert!(!app.tabs[0].is_parked_slot(&pane, cx));
        assert!(pane.contains_focused(window, cx));
        assert_eq!(app.tabs.len(), 2);
    });
}

#[gpui_kit::test]
fn equal_pane_numbers_on_different_daemons_preserve_notification_destination(
    cx: &mut TestAppContext,
) {
    use lyrel_ui_base::session::{RemoteRef, RemoteTarget, WindowView, WindowViews};
    let (app, mut window, _remote_stream) = crate::ui::app::test_window::harness_with_pane(cx);
    let dir = isolated(&mut window);
    let route = RemoteRef::new(
        RemoteTarget::direct("me", "notification-host", 22),
        WorkspaceId::new(),
    );
    let view = WindowView::on_remote(route.clone());
    let (remote, native, _native_stream) = app.update_in(&mut window, |app, window, cx| {
        app.workspace = view.id;
        WorkspaceStore::install_for_test(
            cx,
            WindowViews {
                views: vec![view],
                active: None,
            },
        );
        let remote = app.tabs[0].pane.first_leaf().unwrap();
        remote.terminal().unwrap().update(cx, |terminal, _| {
            terminal.set_workspace(Some(crate::legacy_terminal::route::PaneWorkspace {
                workspace: route.workspace,
                target: route.target.clone(),
                spec: None,
                label: None,
                resize_echo: false,
            }));
        });
        let (native, stream) = crate::legacy_terminal::view::quiet_test_ssh_pane(1, window, cx);
        app.tabs[0].pane.split_leaf(
            remote.entity_id(),
            gpui_kit::Axis::Horizontal,
            false,
            PaneSlot::Ready(native.clone()),
        );
        let focus = native.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        let source = app.notification_source(window, cx);
        window.notify_app(Notification::info("focused native pane").source(source), cx);
        window.notify_app(
            Notification::info("asynchronous native pane").pane(
                Some(app.workspace),
                1,
                crate::legacy_terminal::route::PaneRoute::Local.is_local(),
            ),
            cx,
        );
        (remote, native, stream)
    });
    settle(&mut window);
    restart(&mut window, &dir);
    let records: Vec<_> =
        window.read(|cx| history(cx).read(cx).records().map(Record::id).collect());
    for id in records {
        window.update(|window, cx| window.focus(&remote.focus_handle(cx), cx));
        window.update(|window, cx| window.click("status-notifications", cx));
        settle(&mut window);
        window.update(|window, cx| window.click(format!("notification-source-{id}"), cx));
        settle(&mut window);
        window.update(|window, cx| {
            assert!(
                native.read(cx).focus_handle.is_focused(window),
                "a different daemon's equal pane number must not steal navigation"
            );
            assert!(!remote.contains_focused(window, cx));
        });
    }
}

#[gpui_kit::test]
fn a_forgotten_remote_notification_cannot_reopen_as_a_local_workspace(cx: &mut TestAppContext) {
    use crate::ui::machine_mirror::MachineMirrors;
    use lyrel_core::core::machine::{Machine, Tab, Workspace};
    use lyrel_ui_base::session::{RemoteRef, RemoteTarget, WindowView, WindowViews};

    let (app, mut window) = harness(cx);
    let _dir = isolated(&mut window);
    let remote = RemoteRef::new(
        RemoteTarget::direct("me", "forgotten-notification-host", 22),
        WorkspaceId::new(),
    );
    let view = WindowView::on_remote(remote.clone());
    let tab = Tab::leaf(41);
    let source = Source {
        workspace: view.id,
        machine_workspace: remote.workspace,
        host: remote.host_id().0,
        tab: Some(tab.id),
        pane: Some(41),
        pane_owner: Some(PaneOwner::Workspace),
        label: "remote workspace · #41".into(),
    };
    window.update(|window, cx| {
        WorkspaceStore::install_for_test(
            cx,
            WindowViews {
                views: vec![view],
                active: None,
            },
        );
        MachineMirrors::install(
            cx,
            remote.host_id(),
            Machine {
                workspaces: vec![Workspace {
                    id: remote.workspace,
                    tabs: vec![tab],
                    ..Workspace::default()
                }],
                panes: Vec::new(),
            },
        );
        window.notify_app(
            Notification::info("remote finished").source(source.clone()),
            cx,
        );
        assert!(source_exists(&source, window, cx));
        WorkspaceStore::remove(cx, source.workspace);
        assert!(MachineMirrors::machine(cx, remote.host_id()).is_some());
        assert!(
            !source_exists(&source, window, cx),
            "a cached remote tree is not a current route to the forgotten workspace"
        );
        assert!(!navigate(&source, window, cx));
    });
    settle(&mut window);
    assert_eq!(messages(&window), ["remote finished"]);
    assert_ne!(
        app.read_with(&window, |app, _| app.workspace),
        source.workspace
    );
}

#[gpui_kit::test]
fn long_literal_messages_remain_readable_and_copyable_in_a_small_window(cx: &mut TestAppContext) {
    use gpui_kit::{px, size};

    let (_, mut window) = harness(cx);
    let _dir = isolated(&mut window);
    window.simulate_resize(size(px(720.), px(480.)));
    let message = format!(
        "SSH failure: **literal** <tag> & 中文\n{}\nEND_OF_NOTIFICATION",
        "C:\\workspace\\deep-directory\\file.txt: permission denied\n".repeat(80)
    );
    let id = uuid::Uuid::new_v4();
    // Exercise a persisted inbox record without an unrelated animated Toast.
    window.update(|_, cx| {
        history(cx).clone().update(cx, |inbox, cx| {
            inbox.append(Record {
                id,
                timestamp: chrono::Utc::now().timestamp(),
                severity: Severity::Error,
                message: message.clone(),
                source: None,
                unread: true,
            });
            cx.notify();
        });
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, cx| window.click(format!("notification-detail-{id}"), cx));
    settle(&mut window);
    window.update(|window, cx| {
        let viewport = window.find("notification-detail-scroll").bounds();
        let message = window.find("notification-detail-message").bounds();
        assert!(message.size.height > viewport.size.height);
        assert!(message.top() >= viewport.top());
        assert!(window.find("notification-detail-copy").bounds().bottom() <= viewport.top());
        window.press("end", cx);
    });
    settle(&mut window);
    window.update(|window, cx| {
        let viewport = window.find("notification-detail-scroll").bounds();
        assert!(
            window.find("notification-detail-message").bounds().bottom()
                <= viewport.bottom() + px(1.)
        );
        assert!(window.find("notification-detail-copy").visible());
        window.click("notification-detail-copy", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(message.as_str())
        );
        window.click("notification-detail-back", cx);
    });
    settle(&mut window);
    window.update(|window, cx| {
        assert!(window.find("notification-inbox").visible());
        window.click(format!("notification-copy-{id}"), cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(message.as_str())
        );
    });
}

fn unread(window: &VisualTestContext) -> usize {
    window.read(|cx| history(cx).read(cx).unread_count())
}

fn register_window(app: &Entity<crate::ui::app::LyrelApp>, window: &mut VisualTestContext) {
    let weak = app.downgrade();
    app.update_in(window, |app, window, cx| {
        crate::ui::windows::WindowRegistry::register(
            cx,
            app.workspace,
            window.window_handle(),
            weak,
        );
    });
}

/// The Pending row's element id for one tab's first pane: Host-scoped, the
/// way the production projection builds it. Quiet test panes number their
/// panes from 1 and report as client-local.
fn pending_row_id(
    app: &Entity<crate::ui::app::LyrelApp>,
    window: &VisualTestContext,
    tab: usize,
) -> String {
    let (host, tab_id) = app.read_with(window, |app, cx| {
        (
            lyrel_ui_base::session::WorkspaceStore::host_of(cx, app.workspace).0,
            app.tabs[tab].id(),
        )
    });
    format!("notification-pending-{host}-{tab_id}-{}-local", tab + 1)
}

/// Drive one pane's program records through its real daemon stream — the
/// same frames the daemon publishes for OSC 7501 reports — and wait until
/// the pane's own consumer projection holds them.
fn report_program(
    app: &Entity<crate::ui::app::LyrelApp>,
    window: &mut VisualTestContext,
    stream: &mut crate::daemon::transport::Stream,
    tab: usize,
    frame: lyrel_core::core::program_status::ProgramStatusFrame,
    ready: impl Fn(&lyrel_core::core::program_status::ProgramStatusClient) -> bool,
) {
    use std::time::{Duration, Instant};

    let view = app.read_with(window, |app, _| app.tabs[tab].pane.terminals()[0].clone());
    crate::daemon::protocol::DaemonMsg::ProgramStatus(frame)
        .encode(stream)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        window.background_executor.run_until_parked();
        if view.read_with(window, |view, _| {
            view.with_program_status(|status| ready(status))
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "program status never reached the production pane"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Drive one pane's agent state through its real daemon stream, then let the
/// production foreground poll turn the report into the pane's own status
/// events — the same seam the caffeine consumer tests use.
///
/// The wait is non-rich: Pending projects any observed Waiting pane, while a
/// rich wait is also an eligible history event. These tests are about live
/// attention, so they keep the inbox's record count out of the picture; rich
/// waits and their history entries are covered by the terminal notice
/// consumers.
fn report_agent(
    app: &Entity<crate::ui::app::LyrelApp>,
    window: &mut VisualTestContext,
    stream: &mut crate::daemon::transport::Stream,
    status: crate::core::cli_agent::AgentStatus,
    tab: usize,
) {
    use crate::core::cli_agent::{AgentSessionState, CLIAgent};
    use std::time::{Duration, Instant};

    let view = app.read_with(window, |app, _| app.tabs[tab].pane.terminals()[0].clone());
    let state = AgentSessionState {
        status,
        since_ms: Some(lyrel_core::core::config::unix_now().saturating_mul(1000)),
        rich: false,
        turns: 1,
        ..Default::default()
    };
    crate::daemon::protocol::DaemonMsg::Agent(Some(CLIAgent::OhMyPi))
        .encode(stream)
        .unwrap();
    crate::daemon::protocol::DaemonMsg::AgentStatus(Some(Box::new(state.clone())))
        .encode(stream)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        window.background_executor.run_until_parked();
        if view.read_with(window, |view, _| {
            view.agent_session() == Some(state.clone())
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "agent report never reached the production pane"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.poll_foreground(window, cx);
        });
    });
}

#[gpui_kit::test]
fn opening_the_bell_preserves_unread_and_each_acknowledgement_targets_its_record(
    cx: &mut TestAppContext,
) {
    let (app, mut window, _streams) = harness_with_tabs(cx, 1);
    let _dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    window.update(|window, cx| {
        window.notify_app(Notification::info("first event"), cx);
        window.notify_app(Notification::info("second event"), cx);
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    assert_eq!(
        unread(&window),
        2,
        "opening the bell preserves unread state"
    );
    let ids: Vec<_> = window.read(|cx| history(cx).read(cx).records().map(Record::id).collect());
    window.update(|window, cx| window.click(format!("notification-detail-{}", ids[0]), cx));
    settle(&mut window);
    assert_eq!(
        unread(&window),
        1,
        "opening the details acknowledges only that record"
    );
    window.update(|window, cx| window.click("notification-detail-back", cx));
    settle(&mut window);
    window.update(|window, cx| window.click(format!("notification-source-{}", ids[1]), cx));
    settle(&mut window);
    assert_eq!(
        unread(&window),
        0,
        "going to the source acknowledges the navigated record"
    );
}

#[gpui_kit::test]
fn waiting_pane_projects_into_pending_across_filters_and_resolves_live(cx: &mut TestAppContext) {
    let (app, mut window, mut streams) = harness_with_tabs(cx, 1);
    let dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, _| {
        assert!(
            window.try_find("notification-pending").is_none(),
            "no waiting pane, no Pending section"
        );
    });
    report_agent(
        &app,
        &mut window,
        &mut streams[0],
        crate::core::cli_agent::AgentStatus::Waiting,
        0,
    );
    settle(&mut window);
    let pending_id = pending_row_id(&app, &window, 0);
    let waited = {
        let age = t(L10nKey::AgeUnderMinute).to_string();
        lyrel_ui_base::i18n::t_fmt(L10nKey::AgentWaitingFor, &[("age", &age)])
    };
    window.update(|window, _| {
        assert!(window.find("notification-pending").visible());
        assert!(window.find(pending_id.clone()).visible());
        assert!(window.find(format!("{pending_id}-source")).visible());
        assert!(
            window.try_find_by_label(waited.as_str()).is_some(),
            "the pending row names how long the pane has been waiting"
        );
    });
    window.update(|window, cx| window.click("notification-filter-unread", cx));
    settle(&mut window);
    window.update(|window, _| {
        assert!(
            window.find("notification-pending").visible(),
            "Pending stays visible under the Unread filter"
        );
        assert!(window.find("notification-inbox-no-unread").visible());
    });
    report_agent(
        &app,
        &mut window,
        &mut streams[0],
        crate::core::cli_agent::AgentStatus::Working,
        0,
    );
    settle(&mut window);
    window.update(|window, _| {
        assert!(
            window.try_find("notification-pending").is_none(),
            "a resolved pane leaves Pending at once"
        );
    });
    // Persistence holds event history only: a restart projects an empty
    // Pending list from a world with no observed waiting panes.
    restart(&mut window, &dir);
    assert!(messages(&window).is_empty());
    assert!(
        window.read(super::pending).is_empty(),
        "Pending is a live projection, never persisted"
    );
}

#[gpui_kit::test]
fn pending_drops_when_the_waiting_tab_is_no_longer_current(cx: &mut TestAppContext) {
    let (app, mut window, mut streams) = harness_with_tabs(cx, 2);
    let _dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    report_agent(
        &app,
        &mut window,
        &mut streams[0],
        crate::core::cli_agent::AgentStatus::Waiting,
        0,
    );
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, _| assert!(window.find("notification-pending").visible()));
    app.update_in(&mut window, |app, _, cx| {
        app.tabs.remove(0);
        app.tabs.select(0);
        cx.notify();
    });
    settle(&mut window);
    window.update(|window, _| {
        assert!(
            window.try_find("notification-pending").is_none(),
            "a removed tab takes its Pending row with it"
        );
    });
}

#[gpui_kit::test]
fn pending_source_navigation_focuses_the_waiting_pane_and_previews_parked_panes(
    cx: &mut TestAppContext,
) {
    let (app, mut window, mut streams) = harness_with_tabs(cx, 2);
    let _dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    report_agent(
        &app,
        &mut window,
        &mut streams[0],
        crate::core::cli_agent::AgentStatus::Waiting,
        0,
    );
    let pane = app.read_with(&window, |app, _| app.tabs[0].pane.first_leaf().unwrap());
    let source_button = format!("{}-source", pending_row_id(&app, &window, 0));
    app.update_in(&mut window, |app, _, cx| {
        app.tabs.select(1);
        cx.notify();
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, cx| window.click(source_button.clone(), cx));
    settle(&mut window);
    app.update_in(&mut window, |app, window, cx| {
        assert_eq!(app.tabs.active_index(), 0);
        assert!(
            pane.contains_focused(window, cx),
            "pending navigation selects and focuses the waiting pane"
        );
    });
    // A parked waiting pane previews instead of restoring or focusing.
    window.dispatch_action(lyrel_ui_base::actions::ParkPane);
    settle(&mut window);
    app.update_in(&mut window, |app, _, cx| {
        app.tabs.select(1);
        cx.notify();
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, cx| window.click(source_button, cx));
    settle(&mut window);
    app.update_in(&mut window, |app, window, cx| {
        assert_eq!(app.tabs.active_index(), 0);
        assert!(app.tabs[0].is_parked_slot(&pane, cx));
        assert!(
            !pane.contains_focused(window, cx),
            "a parked source previews without stealing focus"
        );
    });
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("parked-preview").visible());
    });
}

#[gpui_kit::test]
fn mark_all_as_read_acknowledges_history_without_clearing_pending(cx: &mut TestAppContext) {
    let (app, mut window, mut streams) = harness_with_tabs(cx, 1);
    let _dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    report_agent(
        &app,
        &mut window,
        &mut streams[0],
        crate::core::cli_agent::AgentStatus::Waiting,
        0,
    );
    window.update(|window, cx| {
        window.notify_app(Notification::info("ordinary result"), cx);
    });
    settle(&mut window);
    assert_eq!(unread(&window), 1);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, cx| window.click("notification-mark-all-read", cx));
    settle(&mut window);
    assert_eq!(
        unread(&window),
        0,
        "Mark all as read acknowledges every historical record"
    );
    window.update(|window, _| {
        assert!(
            window.find("notification-pending").visible(),
            "an unresolved Pending entry survives Mark all as read"
        );
    });
}

#[gpui_kit::test]
fn keyboard_reaches_pending_actions_in_the_open_bell(cx: &mut TestAppContext) {
    let (app, mut window, mut streams) = harness_with_tabs(cx, 1);
    let _dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    report_agent(
        &app,
        &mut window,
        &mut streams[0],
        crate::core::cli_agent::AgentStatus::Waiting,
        0,
    );
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    let button_id = format!("{}-source", pending_row_id(&app, &window, 0));
    // Tab through the popover's actions until the pending source button holds
    // focus, then Enter activates it — no pointer involved.
    let mut focused = false;
    for _ in 0..32 {
        window.update(|window, cx| window.press("tab", cx));
        settle(&mut window);
        if window.update(|window, _| window.find(button_id.clone()).focused()) == Some(true) {
            focused = true;
            break;
        }
    }
    assert!(focused, "Tab reaches the pending Go to source action");
    window.update(|window, cx| window.press("enter", cx));
    settle(&mut window);
    app.update_in(&mut window, |app, window, cx| {
        assert!(
            app.tabs[0]
                .pane
                .first_leaf()
                .unwrap()
                .contains_focused(window, cx)
        );
    });
}

#[gpui_kit::test]
fn vanished_source_keeps_full_copyable_text_with_navigation_unavailable(cx: &mut TestAppContext) {
    let (app, mut window, _streams) = harness_with_tabs(cx, 2);
    let _dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    app.update_in(&mut window, |app, window, cx| {
        let source = app.notification_source(window, cx);
        window.notify_app(
            Notification::info("vanished source text").source(source),
            cx,
        );
    });
    settle(&mut window);
    let id = window.read(|cx| history(cx).read(cx).records().next().unwrap().id());
    app.update_in(&mut window, |app, _, cx| {
        app.tabs.remove(0);
        cx.notify();
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, _| {
        let button = window.find(format!("notification-source-{id}"));
        assert_eq!(
            button.disabled(),
            Some(true),
            "a vanished source has unavailable navigation"
        );
        let label = button.label().unwrap().to_string();
        assert!(
            label.contains(t(L10nKey::NotificationSourceUnavailable)),
            "the row still names the source and says why navigation is off: {label}"
        );
    });
    // The full text survives with copy in the details.
    window.update(|window, cx| window.click(format!("notification-detail-{id}"), cx));
    settle(&mut window);
    window.update(|window, cx| {
        assert!(window.find("notification-detail-message").visible());
        window.click("notification-detail-copy", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("vanished source text")
        );
    });
}

#[gpui_kit::test]
fn blocked_program_stays_in_pending_under_unread_and_resolves_without_disturbing_waiting_agents(
    cx: &mut TestAppContext,
) {
    use lyrel_core::core::program_status::{
        BlockedKind, ProgramDelta, ProgramRecord, ProgramSnapshot, ProgramState, ProgramStatusFrame,
    };

    let (app, mut window, mut streams) = harness_with_tabs(cx, 2);
    let _dir = isolated(&mut window);
    lyrel_ui_base::i18n::set_locale("en");
    register_window(&app, &mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);
    window.update(|window, _| {
        assert!(
            window.try_find("notification-pending").is_none(),
            "no waiting or blocked pane, no Pending section"
        );
    });
    // An OSC 7501 `blocked` report arrives over the pane's real daemon
    // stream, the same frames the daemon publishes for the escape sequence.
    let blocked_row = pending_row_id(&app, &window, 0);
    let now_nanos = lyrel_core::core::config::unix_now().saturating_mul(1_000_000_000);
    report_program(
        &app,
        &mut window,
        &mut streams[0],
        0,
        ProgramStatusFrame::Baseline(ProgramSnapshot::new(
            "sess-blocked".into(),
            1,
            1,
            vec![ProgramRecord::new(
                "build/check".into(),
                ProgramState::Blocked,
                Some(BlockedKind::Permission),
                Some("builder".into()),
                None,
                Some("Approve?".into()),
                None,
                now_nanos,
                1,
                1,
            )],
        )),
        |status| {
            status
                .records()
                .any(|record| record.state() == ProgramState::Blocked)
        },
    );
    settle(&mut window);
    let projection = window.read(pending);
    assert_eq!(
        projection.len(),
        1,
        "the blocked pane projects into Pending"
    );
    assert_eq!(
        projection[0].state,
        PendingState::Blocked(Some(BlockedKind::Permission))
    );
    assert!(projection[0].since_ms.is_some());
    let detail = {
        let age = t(L10nKey::AgeUnderMinute).to_string();
        let waited = lyrel_ui_base::i18n::t_fmt(L10nKey::AgentWaitingFor, &[("age", &age)]);
        format!("{} · {waited}", t(L10nKey::ProgramPermission))
    };
    window.update(|window, _| {
        assert!(window.find("notification-pending").visible());
        assert!(window.find(blocked_row.clone()).visible());
        assert!(window.find(format!("{blocked_row}-source")).visible());
        assert!(
            window.try_find_by_label(detail.as_str()).is_some(),
            "the pending row names why the program is blocked"
        );
    });
    // An unresolved blocker stays visible under the Unread filter.
    window.update(|window, cx| window.click("notification-filter-unread", cx));
    settle(&mut window);
    window.update(|window, _| {
        assert!(
            window.find("notification-pending").visible(),
            "an unresolved blocked program stays visible under Unread"
        );
        assert!(window.find(blocked_row.clone()).visible());
        assert!(window.find("notification-inbox-no-unread").visible());
    });
    // A waiting agent joins Pending without disturbing the blocked row.
    report_agent(
        &app,
        &mut window,
        &mut streams[1],
        crate::core::cli_agent::AgentStatus::Waiting,
        1,
    );
    settle(&mut window);
    let waiting_row = pending_row_id(&app, &window, 1);
    window.update(|window, _| {
        assert!(window.find(blocked_row.clone()).visible());
        assert!(window.find(waiting_row.clone()).visible());
    });
    // `state=clear` resolves the program: its row disappears while the
    // waiting agent's row stays.
    report_program(
        &app,
        &mut window,
        &mut streams[0],
        0,
        ProgramStatusFrame::Update(ProgramDelta::new(
            "sess-blocked".into(),
            2,
            2,
            Vec::new(),
            vec!["build/check".into()],
        )),
        |status| status.records().next().is_none(),
    );
    settle(&mut window);
    window.update(|window, _| {
        assert!(
            window.try_find(blocked_row.clone()).is_none(),
            "a resolved program leaves Pending at once"
        );
        assert!(
            window.find(waiting_row.clone()).visible(),
            "the waiting agent is undisturbed by the program resolving"
        );
    });
    let projection = window.read(pending);
    assert_eq!(projection.len(), 1);
    assert_eq!(projection[0].state, PendingState::Waiting);
    // The agent settling empties Pending entirely.
    report_agent(
        &app,
        &mut window,
        &mut streams[1],
        crate::core::cli_agent::AgentStatus::Working,
        1,
    );
    settle(&mut window);
    window.update(|window, _| {
        assert!(window.try_find("notification-pending").is_none());
    });
}

#[gpui_kit::test]
fn inbox_drill_slides_horizontally_scales_speed_and_honors_reduce(cx: &mut TestAppContext) {
    let (_app, mut window) = harness(cx);
    let _dir = isolated(&mut window);
    let set_motion = |window: &mut VisualTestContext,
                      pref: lyrel_core::core::config::MotionPreference| {
        window.update(|_, cx| {
            cx.global_mut::<lyrel_ui_base::config::Config>()
                .motion_preference = pref;
            crate::ui::motion::apply(cx);
        });
        window.run_until_parked();
    };
    set_motion(
        &mut window,
        lyrel_core::core::config::MotionPreference::Allow,
    );

    let id = uuid::Uuid::new_v4();
    window.update(|_, cx| {
        history(cx).clone().update(cx, |inbox, cx| {
            inbox.append(Record {
                id,
                timestamp: 100,
                severity: Severity::Info,
                message: "Drill transition test notification".into(),
                source: None,
                unread: true,
            });
            cx.notify();
        });
    });
    settle(&mut window);
    window.update(|window, cx| window.click("status-notifications", cx));
    settle(&mut window);

    // List -> Detail slides from +DETAIL_SLIDE (right) to 0.
    window.update(|window, cx| window.click(format!("notification-detail-{id}"), cx));
    window.run_until_parked();
    let detail_x_start = window.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "List -> Detail should animate under Normal motion"
        );
        window.find("notification-detail").bounds().origin.x
    });
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(250));
    window.run_until_parked();
    let detail_x_settled = window.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "settled List -> Detail must request 0 trailing frames"
        );
        window.find("notification-detail").bounds().origin.x
    });
    assert!(
        detail_x_start > detail_x_settled,
        "List -> Detail must enter from the right (+DETAIL_SLIDE): start={detail_x_start:?}, settled={detail_x_settled:?}"
    );

    // Detail -> List (Back) slides from -DETAIL_SLIDE (left) to 0.
    window.update(|window, cx| window.click("notification-detail-back", cx));
    window.run_until_parked();
    let list_x_start = window.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "Detail -> List should animate under Normal motion"
        );
        window.find("notification-inbox").bounds().origin.x
    });
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(250));
    window.run_until_parked();
    let list_x_settled = window.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "settled Detail -> List must request 0 trailing frames"
        );
        window.find("notification-inbox").bounds().origin.x
    });
    assert!(
        list_x_start < list_x_settled,
        "Detail -> List must enter from the left (-DETAIL_SLIDE): start={list_x_start:?}, settled={list_x_settled:?}"
    );

    // Snappy (0.5x = 95ms) settles well before Normal's 190ms base duration.
    set_motion(
        &mut window,
        lyrel_core::core::config::MotionPreference::Snappy,
    );
    window.update(|window, cx| window.click(format!("notification-detail-{id}"), cx));
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "Snappy drill should still animate initially"
        );
    });
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(110));
    window.run_until_parked();
    window.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Snappy drill (95ms) must settle by 110ms"
        );
    });

    // Reduce / Off settles in 0 animation frames in both directions.
    set_motion(
        &mut window,
        lyrel_core::core::config::MotionPreference::Reduce,
    );
    window.update(|window, cx| window.click("notification-detail-back", cx));
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Detail -> List under Reduce must settle in 0 animation frames"
        );
        assert_eq!(
            window.find("notification-inbox").bounds().origin.x,
            list_x_settled,
            "Detail -> List under Reduce renders immediately at settled position"
        );
    });
    window.update(|window, cx| window.click(format!("notification-detail-{id}"), cx));
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "List -> Detail under Reduce must settle in 0 animation frames"
        );
        assert_eq!(
            window.find("notification-detail").bounds().origin.x,
            detail_x_settled,
            "List -> Detail under Reduce renders immediately at settled position"
        );
    });
}
