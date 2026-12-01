//! The Native SSH Files path row: one row under the tool tabs holds the
//! scrollable breadcrumb and the fixed Refresh/More tiles, and Go to Path
//! swaps that row for a full-width editor in the same slot.

use super::*;
use crate::daemon::protocol::{DaemonMsg, RemoteContext, RemoteKind, SshPhase};
use crate::daemon::transport::Stream;
use crate::ui::app::test_window::harness_with_pane;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, MouseButton, ScrollDelta, TestAppContext, VisualTestContext, point};

fn settle(vcx: &mut VisualTestContext) {
    vcx.executor().advance_clock(Duration::from_millis(100));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.run_until_parked();
}

fn click_label(vcx: &mut VisualTestContext, label: &str) {
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label(label);
        let center = item.bounds().center();
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    });
    settle(vcx);
}

/// A window browsing the quiet test pane as a connected native SSH Host.
fn sftp_harness(cx: &mut TestAppContext) -> (Entity<LyrelApp>, VisualTestContext, Stream) {
    let (app, mut vcx, mut stream) = harness_with_pane(cx);
    vcx.update(|_, _| lyrel_ui_base::i18n::set_locale("en"));
    DaemonMsg::RemoteContext(Some(RemoteContext {
        kind: RemoteKind::NativeSsh,
        argv: vec![],
        target: "sftp-path-row".into(),
    }))
    .encode(&mut stream)
    .unwrap();
    DaemonMsg::SshStatus {
        phase: SshPhase::Connected,
    }
    .encode(&mut stream)
    .unwrap();
    DaemonMsg::Cwd(std::path::PathBuf::from("/srv/repo"))
        .encode(&mut stream)
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let ready = app.update_in(&mut vcx, |app, window, cx| {
            app.right_panel_visible = true;
            app.right_panel_tab = lyrel_core::core::config::RightPanelTab::Files;
            let Some(pane) = app.tabs[app.tabs.active_index()].detail_pane(window, cx) else {
                return false;
            };
            let view = pane.read(cx);
            view.remote_context()
                .is_some_and(|remote| remote.kind == RemoteKind::NativeSsh)
                && matches!(view.ssh_phase(), Some(SshPhase::Connected))
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pane did not report a connected native SSH context"
        );
        settle(&mut vcx);
    }
    app.update_in(&mut vcx, |app, window, cx| {
        assert!(app.sftp_sync_pane(Some(1), window, cx));
    });
    settle(&mut vcx);
    settle(&mut vcx);
    (app, vcx, stream)
}

/// Put a path on screen without a daemon round trip and let the lane settle.
fn show_path(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext, path: &str) {
    app.update_in(vcx, |app, _window, cx| {
        app.sftp_panel.cwd = path.to_string();
        cx.notify();
    });
    settle(vcx);
    settle(vcx);
}

/// A path too long for the lane to show whole, ending in a Unicode
/// directory name.
fn long_path(depth: usize) -> String {
    let nested = vec!["a-very-long-directory-name"; depth].join("/");
    format!("/srv/{nested}/终端/工作目录")
}

#[gpui_kit::test]
fn the_first_row_holds_the_scrollable_breadcrumb_and_fixed_actions(cx: &mut TestAppContext) {
    let (_app, mut vcx, _stream) = sftp_harness(cx);
    vcx.update(|window, _| {
        let header = window.find("side-panel-tool-header");
        let row = window.find("sftp-path-row");
        let row_bounds = row.bounds();
        let lane = window.find("sftp-breadcrumb");
        let crumb = window.find("sftp-crumb-/");
        let refresh = window.find("panel-sftp-refresh");
        let more = window.find("panel-sftp-menu");

        assert!(
            row_bounds.top() >= header.bounds().bottom() - gpui_kit::px(0.5),
            "the path row is the first row beneath the tool tabs"
        );
        assert!(
            lane.bounds().left() >= row_bounds.left(),
            "the breadcrumb lane lives inside the row"
        );
        assert!(
            lane.bounds().right() <= refresh.bounds().left(),
            "Refresh stays fixed at the lane's trailing edge"
        );
        assert!(more.bounds().left() >= refresh.bounds().right());
        for element in [crumb.bounds(), refresh.bounds(), more.bounds()] {
            assert!(
                (element.center().y - row_bounds.center().y).abs() <= gpui_kit::px(1.),
                "the path and its actions share one vertical centre"
            );
        }
    });
}

#[gpui_kit::test]
fn a_long_path_scrolls_its_lane_and_reveals_the_current_directory(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = sftp_harness(cx);
    let long = long_path(24);
    show_path(&app, &mut vcx, &long);

    vcx.update(|window, _| {
        let lane = window.find("sftp-breadcrumb");
        let lane_right = lane.bounds().right();
        let head = window.find("sftp-crumb-/");
        let tail_id = SharedString::from(format!("sftp-crumb-{long}"));
        let tail = window.find(tail_id);
        assert!(
            head.bounds().left() < lane.bounds().left(),
            "a long path scrolls its ancestors out of the lane instead of wrapping"
        );
        assert!(
            tail.bounds().right() <= lane_right + gpui_kit::px(1.),
            "navigation reveals the current directory"
        );
        // The actions stay fixed and reachable however long the path is.
        let row_right = window.find("sftp-path-row").bounds().right();
        assert!(window.find("panel-sftp-refresh").bounds().right() <= row_right);
        assert!(window.find("panel-sftp-menu").bounds().right() <= row_right);
    });
}

#[gpui_kit::test]
fn resizing_re_reveals_the_current_directory(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = sftp_harness(cx);
    // A known wide window first: the panel sits at its preferred width, so
    // the narrowing below is a real change in the breadcrumb lane.
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(900.)));
    settle(&mut vcx);
    settle(&mut vcx);
    let long = long_path(16);
    show_path(&app, &mut vcx, &long);

    // Wheel back to the ancestors: the current directory may leave the
    // viewport when the user goes looking for its parents.
    vcx.update(|window, cx| {
        window.scroll("sftp-breadcrumb", ScrollDelta::Lines(point(500., 0.)), cx);
    });
    settle(&mut vcx);
    let wide_lane = vcx.update(|window, _| {
        let lane = window.find("sftp-breadcrumb");
        let tail_id = SharedString::from(format!("sftp-crumb-{long}"));
        assert!(
            window.find(tail_id).bounds().right() > lane.bounds().right(),
            "the wheel scrolls the lane back toward the ancestors"
        );
        lane.bounds().size.width
    });

    // A width change re-reveals the tail on the frames that follow it.
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(500.), gpui_kit::px(900.)));
    settle(&mut vcx);
    settle(&mut vcx);
    vcx.update(|window, _| {
        let lane = window.find("sftp-breadcrumb");
        let tail_id = SharedString::from(format!("sftp-crumb-{long}"));
        assert!(
            lane.bounds().size.width < wide_lane,
            "the narrower window must narrow the breadcrumb lane"
        );
        assert!(
            window.find(tail_id).bounds().right() <= lane.bounds().right() + gpui_kit::px(1.),
            "a narrower panel must reveal the current directory again"
        );
        // Narrowing the panel must not push the fixed actions out of line.
        let row = window.find("sftp-path-row");
        assert!(lane.bounds().right() <= window.find("panel-sftp-refresh").bounds().left());
        for action in [
            window.find("panel-sftp-refresh"),
            window.find("panel-sftp-menu"),
        ] {
            assert!(
                action.bounds().left() >= row.bounds().left()
                    && action.bounds().right() <= row.bounds().right(),
                "the actions stay inside the narrow row"
            );
            assert!(
                (action.bounds().center().y - row.bounds().center().y).abs() <= gpui_kit::px(1.),
                "the actions stay vertically aligned in a narrow panel"
            );
        }
    });
}

#[gpui_kit::test]
fn go_to_path_swaps_the_row_for_a_full_width_editor(cx: &mut TestAppContext) {
    let (_app, mut vcx, _stream) = sftp_harness(cx);
    vcx.update(|window, cx| window.click("panel-sftp-menu", cx));
    settle(&mut vcx);
    click_label(&mut vcx, t(L10nKey::SftpMenuGotoPath));
    // The editor opens on the effect cycle after the menu hands focus back.
    settle(&mut vcx);

    let (editor_w, row_w) = vcx.update(|window, _| {
        let row = window.find("sftp-path-row");
        let edit = window.find("sftp-path-edit");
        assert!(
            window.try_find("sftp-breadcrumb").is_none(),
            "the editor takes the path row's slot, not a second row"
        );
        assert!(
            window.try_find("panel-sftp-refresh").is_none()
                && window.try_find("panel-sftp-menu").is_none(),
            "the actions step aside while the editor is up"
        );
        (edit.bounds().size.width, row.bounds().size.width)
    });
    assert!(
        editor_w > row_w - gpui_kit::px(40.),
        "the editor spans the row minus its content insets"
    );

    vcx.simulate_keystrokes("escape");
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(
            window.try_find("sftp-path-edit").is_none(),
            "Escape cancels"
        );
        assert!(
            window.try_find("sftp-breadcrumb").is_some(),
            "the breadcrumb returns"
        );
        assert!(
            window.try_find("panel-sftp-refresh").is_some()
                && window.try_find("panel-sftp-menu").is_some(),
            "the actions return when editing ends"
        );
    });
}

#[gpui_kit::test]
fn double_click_opens_the_editor_and_enter_submits(cx: &mut TestAppContext) {
    let (_app, mut vcx, _stream) = sftp_harness(cx);
    vcx.update(|window, cx| window.double_click("sftp-breadcrumb", cx));
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(
            window.try_find("sftp-path-edit").is_some(),
            "the existing double-click gesture opens the same editor"
        );
        assert!(window.try_find("panel-sftp-refresh").is_none());
    });

    vcx.simulate_keystrokes("enter");
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(
            window.try_find("sftp-path-edit").is_none(),
            "Enter submits the path"
        );
        assert!(
            window.try_find("panel-sftp-refresh").is_some()
                && window.try_find("panel-sftp-menu").is_some(),
            "the actions return when editing ends"
        );
    });
}

fn drain_terminal_input(stream: &mut Stream) -> String {
    use crate::daemon::protocol::ClientMsg;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let mut out = Vec::new();
    while let Ok(msg) = ClientMsg::read(stream) {
        if let ClientMsg::Input(bytes) = msg {
            out.extend_from_slice(&bytes);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[gpui_kit::test]
fn sftp_rows_support_remote_drag_subfolder_drop_and_context_actions(cx: &mut TestAppContext) {
    use lyrel_core::daemon::protocol::SftpEntryKind;

    let (app, mut vcx, mut stream) = sftp_harness(cx);
    let local_drop = tempfile::tempdir().expect("tempdir");
    let drop_file = local_drop.path().join("upload.txt");
    std::fs::write(&drop_file, "hello sftp").unwrap();

    // Seed SFTP directory entries: a subfolder `sub` and a file `app.rs`.
    app.update_in(&mut vcx, |app, _, cx| {
        app.sftp_panel.nav_gen += 1;
        app.sftp_panel.error = None;
        app.sftp_panel.cwd = "/srv/repo".to_string();
        app.sftp_panel.entries = vec![
            SftpEntry {
                name: "sub".into(),
                kind: SftpEntryKind::Dir,
                size: 0,
                mtime: 0,
                permissions: 0o755,
                target_is_dir: false,
            },
            SftpEntry {
                name: "app.rs".into(),
                kind: SftpEntryKind::File,
                size: 42,
                mtime: 0,
                permissions: 0o644,
                target_is_dir: false,
            },
        ];
        app.sftp_panel.loading = false;
        cx.notify();
    });
    settle(&mut vcx);

    // 1. SFTP row acts as a RemotePathDrag drag source and drops onto the terminal.
    let _ = drain_terminal_input(&mut stream);
    let file_center = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label("app.rs").bounds().center()
    });
    let drag_target = point(px(300.), px(300.));
    vcx.update(|window, cx| {
        window.pointer_move(file_center, None, cx);
        window.pointer_down(file_center, MouseButton::Left, cx);
        window.pointer_move(drag_target, Some(MouseButton::Left), cx);
        assert!(
            cx.has_active_drag(),
            "dragging an SFTP row must start an active RemotePathDrag"
        );
        window.pointer_up(drag_target, MouseButton::Left, cx);
    });
    settle(&mut vcx);
    let drop_input = drain_terminal_input(&mut stream);
    assert!(
        drop_input.contains("/srv/repo/app.rs"),
        "dropping SFTP RemotePathDrag onto terminal must insert remote path, got {drop_input:?}"
    );

    // 2. Dropping desktop files onto a subfolder row uploads into that subfolder.
    let sub_center = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label("sub").bounds().center()
    });
    vcx.simulate_event(gpui_kit::FileDropEvent::Entered {
        position: sub_center,
        paths: ExternalPaths(vec![drop_file.clone()].into()),
    });
    vcx.simulate_event(gpui_kit::FileDropEvent::Submit {
        position: sub_center,
    });
    settle(&mut vcx);
    let specs = app.read_with(&vcx, |app, _| app.sftp_panel.last_upload_specs.clone());
    assert_eq!(
        specs.len(),
        1,
        "dropping onto subfolder row must trigger exactly one upload, got {specs:?}"
    );
    assert_eq!(
        specs[0].remote, "/srv/repo/sub/upload.txt",
        "dropping onto subfolder row must upload into that subfolder"
    );

    // Clear the expected headless daemon-absent transfer error so rows remain visible for step 3.
    app.update_in(&mut vcx, |app, _, cx| {
        app.sftp_panel.error = None;
        cx.notify();
    });
    settle(&mut vcx);

    // 3. Subfolder row context menu exposes Cd Here and Pin as Group.
    let _ = drain_terminal_input(&mut stream);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let pos = window.find_by_label("sub").bounds().center();
        window.pointer_move(pos, None, cx);
        window.pointer_down(pos, MouseButton::Right, cx);
        window.pointer_up(pos, MouseButton::Right, cx);
    });
    settle(&mut vcx);
    click_label(&mut vcx, t(L10nKey::FileTreeContextCdHere));
    let cd_input = drain_terminal_input(&mut stream);
    assert!(
        cd_input.contains("cd ") && cd_input.contains("/srv/repo/sub"),
        "Cd Here must run cd in the active terminal, got {cd_input:?}"
    );

    vcx.update(|window, cx| {
        window.render_frame(cx);
        let pos = window.find_by_label("sub").bounds().center();
        window.pointer_move(pos, None, cx);
        window.pointer_down(pos, MouseButton::Right, cx);
        window.pointer_up(pos, MouseButton::Right, cx);
    });
    settle(&mut vcx);
    click_label(&mut vcx, t(L10nKey::FileTreeContextPinAsGroup));
    let pinned = app.read_with(&vcx, |app, _| {
        app.sidebar_groups
            .pinned
            .iter()
            .any(|g| g.folder.as_deref() == Some("/srv/repo/sub"))
    });
    assert!(pinned, "Pin as Group must pin /srv/repo/sub as a group");

    // 4. File row context menu exposes Insert Path and Attach to Agent.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let pos = window.find_by_label("app.rs").bounds().center();
        window.pointer_move(pos, None, cx);
        window.pointer_down(pos, MouseButton::Right, cx);
        window.pointer_up(pos, MouseButton::Right, cx);
    });
    settle(&mut vcx);
    click_label(&mut vcx, t(L10nKey::FileTreeContextInsertPath));
    let insert_input = drain_terminal_input(&mut stream);
    assert!(
        insert_input.contains("/srv/repo/app.rs"),
        "Insert Path must paste the remote path into the terminal, got {insert_input:?}"
    );

    // Mark a running coding agent on the active pane so Attach to Agent pastes `@path `.
    DaemonMsg::Agent(Some(crate::core::cli_agent::CLIAgent::Pi))
        .encode(&mut stream)
        .unwrap();
    settle(&mut vcx);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let pos = window.find_by_label("app.rs").bounds().center();
        window.pointer_move(pos, None, cx);
        window.pointer_down(pos, MouseButton::Right, cx);
        window.pointer_up(pos, MouseButton::Right, cx);
    });
    settle(&mut vcx);
    click_label(&mut vcx, t(L10nKey::FileTreeContextAttachAgent));
    let attach_input = drain_terminal_input(&mut stream);
    assert!(
        attach_input.contains("@/srv/repo/app.rs"),
        "Attach to Agent must paste @path into the running agent pane, got {attach_input:?}"
    );
}
