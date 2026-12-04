use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, point, px, size};
use lyrel_core::core::config::{DocumentLayout, MotionPreference, RightPanelTab};
use lyrel_insights::github::{ApiError, Kind, Reply, Transport};
use lyrel_ui_base::config::Config;

use crate::ui::app::LyrelApp;
use crate::ui::document_column::HEADER_CELL_TEXT;
use crate::ui::file_tree::FileTreeEvent;
use crate::ui::github::Connection;
use crate::ui::right_panel::WebTab;
use crate::ui::tab::OverlayTop;
use crate::ui::title_bridge::{BODY_FADE_START, BridgeDirection, body_fade_opacity};

fn settle(vcx: &mut VisualTestContext) {
    for _ in 0..4 {
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
    }
    vcx.run_until_parked();
}

fn set_motion(vcx: &mut VisualTestContext, preference: MotionPreference) {
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = preference;
        crate::ui::motion::apply(cx);
    });
    vcx.run_until_parked();
}

fn assert_settled_zero_frames(vcx: &mut VisualTestContext, context: &str) {
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_none(),
            "{context}: title-bridge-pill should be unmounted after settlement"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "{context}: zero trailing animation frames after settlement"
        );
    });
}

fn setup_file_tree_workspace(
    cx: &mut TestAppContext,
    file_names: &[&str],
) -> (
    tempfile::TempDir,
    Vec<PathBuf>,
    Entity<LyrelApp>,
    VisualTestContext,
    crate::daemon::transport::Stream,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = lyrel_core::core::path_spelling::local_spelling_buf(
        std::fs::canonicalize(dir.path()).expect("canonicalize tempdir"),
    );
    let mut paths = Vec::new();
    for name in file_names {
        let p = root.join(name);
        std::fs::write(&p, format!("contents of {name}\n")).expect("write test file");
        paths.push(p);
    }

    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1200.), px(760.)));
    set_motion(&mut vcx, MotionPreference::Allow);

    crate::daemon::protocol::DaemonMsg::Cwd(root.clone())
        .encode(&mut stream)
        .expect("send cwd");
    app.update_in(&mut vcx, |app, _, cx| {
        app.set_document_layout(DocumentLayout::Dock, cx);
        app.right_panel_visible = true;
        app.right_panel_tab = RightPanelTab::Files;
        cx.notify();
    });

    // Wait for pane CWD -> file tree root -> directory entries -> painted row bounds.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        vcx.background_executor.run_until_parked();
        let rooted = app.update_in(&mut vcx, |app, window, cx| {
            app.file_tree_refresh_roots(window, cx);
            app.tab_code().map(|c| c.roots.clone()).unwrap_or_default() == vec![root.clone()]
        });
        if rooted {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for pane cwd root"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let first = paths[0].clone();
    loop {
        app.update_in(&mut vcx, |_, _, cx| cx.notify());
        settle(&mut vcx);
        let ready = app.read_with(&vcx, |app, cx| {
            app.file_tree.read(cx).visible_row_bounds(&first).is_some()
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for file tree row bounds for {}",
            first.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // Settle any right-panel entrance animations before starting measurements.
    vcx.executor().advance_clock(Duration::from_millis(400));
    settle(&mut vcx);

    (dir, paths, app, vcx, stream)
}

fn git(root: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

struct FakeGitHubTransport {
    count: usize,
}

impl FakeGitHubTransport {
    fn with_count(count: usize) -> Self {
        Self { count }
    }
}

impl Transport for FakeGitHubTransport {
    fn authenticated(&self) -> bool {
        true
    }

    fn get(&self, path: &str) -> Result<Reply, ApiError> {
        let body = if path.starts_with("/repos/acme/widgets/issues?") {
            let entries: Vec<String> = (1..=self.count)
                .map(|i| {
                    format!(
                        r#"{{"number": {i}, "title": "Issue title #{i}", "state": "open", "user": {{"login": "octocat"}}, "labels": [], "comments": 0, "created_at": "2026-09-01T10:00:00Z", "updated_at": "2026-09-02T10:00:00Z", "html_url": "https://github.com/acme/widgets/issues/{i}"}}"#
                    )
                })
                .collect();
            format!("[{}]", entries.join(","))
        } else if let Some(rest) = path.strip_prefix("/repos/acme/widgets/issues/") {
            if rest.ends_with("/comments") || rest.contains("/comments?") {
                "[]".to_string()
            } else {
                let num: u64 = rest.parse().unwrap_or(1);
                format!(
                    r#"{{"number": {num}, "title": "Issue title #{num}", "state": "open", "user": {{"login": "octocat"}}, "labels": [], "comments": 0, "created_at": "2026-09-01T10:00:00Z", "updated_at": "2026-09-02T10:00:00Z", "html_url": "https://github.com/acme/widgets/issues/{num}", "body": "Body for issue #{num}"}}"#
                )
            }
        } else {
            return Err(ApiError::NotFound);
        };
        Ok(Reply {
            body: body.into_bytes(),
            has_next: false,
        })
    }
}

fn setup_github_workspace(
    cx: &mut TestAppContext,
    issue_count: usize,
) -> (
    tempfile::TempDir,
    PathBuf,
    Entity<LyrelApp>,
    VisualTestContext,
    crate::daemon::transport::Stream,
) {
    let checkout = tempfile::tempdir().expect("tempdir");
    let root = lyrel_core::core::path_spelling::local_spelling_buf(
        std::fs::canonicalize(checkout.path()).expect("canonicalize"),
    );
    git(&root, &["init", "--quiet"]);
    git(
        &root,
        &["remote", "add", "origin", "https://github.com/acme/widgets"],
    );

    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1200.), px(760.)));
    set_motion(&mut vcx, MotionPreference::Allow);

    let transport: Arc<dyn Transport> = Arc::new(FakeGitHubTransport::with_count(issue_count));
    app.update_in(&mut vcx, |app, _, cx| {
        app.set_document_layout(DocumentLayout::Dock, cx);
        app.github.connector = Some(Arc::new(move || Connection {
            transport: transport.clone(),
        }));
        app.github.kind = Kind::Issues;
        app.right_panel_visible = true;
        app.right_panel_tab = RightPanelTab::GitHub;
        cx.notify();
    });
    crate::daemon::protocol::DaemonMsg::Cwd(root.clone())
        .encode(&mut stream)
        .expect("send cwd");

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        settle(&mut vcx);
        let ready = app.read_with(&vcx, |app, _| {
            app.github
                .lists
                .iter()
                .any(|(q, l)| q.slug.full() == "acme/widgets" && q.kind == Kind::Issues && l.loaded)
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for GitHub list to load"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    vcx.executor().advance_clock(Duration::from_millis(400));
    settle(&mut vcx);

    (checkout, root, app, vcx, stream)
}

fn setup_browser_workspace(
    cx: &mut TestAppContext,
) -> (
    Entity<LyrelApp>,
    VisualTestContext,
    crate::daemon::transport::Stream,
    String,
    String,
) {
    let (app, mut vcx, stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1200.), px(760.)));
    set_motion(&mut vcx, MotionPreference::Allow);

    let tab_a = "web-bridge-a".to_string();
    let tab_b = "web-bridge-b".to_string();
    app.update_in(&mut vcx, |app, _, cx| {
        app.set_document_layout(DocumentLayout::Dock, cx);
        let mut layout = app.tool_layout();
        layout.web_tabs = vec![
            WebTab {
                id: tab_a.clone(),
                address: "https://example.com/alpha".to_string(),
                title: "Alpha Docs".to_string(),
                host: None,
                html_path: None,
                source: None,
            },
            WebTab {
                id: tab_b.clone(),
                address: "https://example.com/beta".to_string(),
                title: "Beta Docs".to_string(),
                host: None,
                html_path: None,
                source: None,
            },
        ];
        layout.show(RightPanelTab::Browser);
        app.store_tool_layout(&layout, cx);
        app.right_panel_visible = true;
        app.right_panel_tab = RightPanelTab::Browser;
        cx.notify();
    });
    vcx.executor().advance_clock(Duration::from_millis(400));
    settle(&mut vcx);

    (app, vcx, stream, tab_a, tab_b)
}

#[gpui_kit::test]
fn file_tree_closed_to_open_bridges_title_fades_body_and_unmounts_cleanly(cx: &mut TestAppContext) {
    let (_dir, paths, app, mut vcx, _stream) =
        setup_file_tree_workspace(cx, &["alpha.rs", "beta.rs"]);
    let alpha = paths[0].clone();

    let source_bounds = app
        .read_with(&vcx, |app, cx| {
            app.file_tree.read(cx).visible_row_bounds(&alpha)
        })
        .expect("alpha.rs row bounds visible in file tree");
    assert!(
        app.read_with(&vcx, |app, _| app.document_front().is_none()),
        "document area starts closed"
    );

    // Click/activate alpha.rs from the file tree while document area is closed.
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(
            &FileTreeEvent::OpenFile {
                path: alpha.clone(),
            },
            window,
            cx,
        );
    });

    // Frame 1 (t = 0ms): bridge pill mounts at source row, body opacity is 0.0.
    let start_pill = vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("title-bridge-pill")
            .expect("closed -> open from file tree mounts title-bridge-pill")
            .bounds()
    });
    assert!(
        (start_pill.origin.x - source_bounds.origin.x)
            .abs()
            .as_f32()
            < 2.0,
        "bridge starts at source row x: got {:?}, expected {:?}",
        start_pill.origin.x,
        source_bounds.origin.x
    );
    let body_op_start = app.read_with(&vcx, |app, cx| {
        app.title_bridge_body_opacity(OverlayTop::Code, cx)
    });
    assert_eq!(
        body_op_start, 0.0,
        "document body starts fully transparent before 45% progress"
    );

    // Let async file read complete while advancing partway into the 220ms bridge.
    vcx.run_until_parked();
    vcx.executor().advance_clock(Duration::from_millis(20));
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
    });
    let early_progress = app
        .read_with(&vcx, |app, _| app.title_bridge.active_progress())
        .expect("bridge active at 20ms");
    assert!(
        early_progress > 0.0 && early_progress < BODY_FADE_START,
        "at 20ms settle progress ({early_progress}) should be in (0, 0.45)"
    );
    assert_eq!(
        app.read_with(&vcx, |app, cx| {
            app.title_bridge_body_opacity(OverlayTop::Code, cx)
        }),
        0.0,
        "body opacity stays 0.0 while progress < 45%"
    );

    // Advance to mid-flight (~80ms total -> settle(80/220) > 0.45): pill is between
    // source row and document header, and body opacity is fading in (0 < op < 1).
    vcx.executor().advance_clock(Duration::from_millis(60));
    let mid_pill = vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        window
            .try_find("title-bridge-pill")
            .expect("title-bridge-pill stays mounted mid-flight")
            .bounds()
    });
    let (mid_progress, endpoints) = app.read_with(&vcx, |app, _| {
        (
            app.title_bridge.active_progress(),
            app.title_bridge.active_endpoints(),
        )
    });
    let mid_progress = mid_progress.expect("bridge active at 80ms");
    let (from, to) = endpoints.expect("bridge endpoints");
    assert!(
        mid_progress > BODY_FADE_START && mid_progress < 1.0,
        "at 80ms progress ({mid_progress}) should be inside body fade window (0.45..1.0)"
    );
    let mid_body_op = app.read_with(&vcx, |app, cx| {
        app.title_bridge_body_opacity(OverlayTop::Code, cx)
    });
    assert!(
        (mid_body_op - body_fade_opacity(mid_progress)).abs() < 0.01
            && mid_body_op > 0.0
            && mid_body_op < 1.0,
        "body opacity ({mid_body_op}) should fade across 45%–100%"
    );
    assert!(
        mid_pill.origin.x < from.origin.x && mid_pill.origin.x > to.origin.x,
        "mid-flight pill x ({:?}) should lie between source ({:?}) and header ({:?})",
        mid_pill.origin.x,
        from.origin.x,
        to.origin.x
    );
    assert!(HEADER_CELL_TEXT > 0.0);

    // Advance past BRIDGE_MS (220ms) and PANEL_SLIDE_MS (260ms) -> clean unmount, 0 trailing frames.
    vcx.executor().advance_clock(Duration::from_millis(240));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "file tree open bridge settled");
    let settled_header = app
        .read_with(&vcx, |app, _| {
            app.title_bridge.settled_header_bounds(OverlayTop::Code)
        })
        .expect("settled editor header bounds recorded");
    assert!(
        settled_header.size.width > px(0.) && settled_header.size.height > px(0.),
        "settled header bounds have non-zero geometry"
    );
    assert_eq!(
        app.read_with(&vcx, |app, cx| {
            app.title_bridge_body_opacity(OverlayTop::Code, cx)
        }),
        1.0
    );
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None
    );
}

#[gpui_kit::test]
fn open_to_open_in_place_switching_triggers_no_title_bridge(cx: &mut TestAppContext) {
    let (_dir, paths, app, mut vcx, _stream) =
        setup_file_tree_workspace(cx, &["alpha.rs", "beta.rs"]);
    let (alpha, beta) = (paths[0].clone(), paths[1].clone());

    // First open (closed -> open) and settle completely.
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(&FileTreeEvent::OpenFile { path: alpha }, window, cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(350));
    settle(&mut vcx);
    assert!(
        app.read_with(&vcx, |app, _| app.document_front()
            == Some(OverlayTop::Code)),
        "code document is open"
    );

    // Click a second file while document area is ALREADY open: zero title bridge!
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(&FileTreeEvent::OpenFile { path: beta }, window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_none(),
            "open -> open file switch must not trigger a cross-column title bridge"
        );
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None
    );
    assert_eq!(
        app.read_with(&vcx, |app, cx| {
            app.title_bridge_body_opacity(OverlayTop::Code, cx)
        }),
        1.0
    );
}

#[gpui_kit::test]
fn file_tree_close_reverses_when_visible_and_falls_back_when_panel_collapsed(
    cx: &mut TestAppContext,
) {
    let (_dir, paths, app, mut vcx, _stream) =
        setup_file_tree_workspace(cx, &["alpha.rs", "beta.rs"]);
    let alpha = paths[0].clone();

    // Open alpha.rs from file tree and settle.
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(
            &FileTreeEvent::OpenFile {
                path: alpha.clone(),
            },
            window,
            cx,
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(350));
    settle(&mut vcx);

    // Close while alpha.rs is still visible in the Files side panel -> reverse bridge!
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        Some(BridgeDirection::Close),
        "closing with visible source row launches reverse title bridge"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_some(),
            "reverse title-bridge-pill mounts on close"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(80));
    let mid_close = vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        window
            .try_find("title-bridge-pill")
            .expect("reverse pill active mid-flight")
            .bounds()
    });
    let (from, to) = app
        .read_with(&vcx, |app, _| app.title_bridge.active_endpoints())
        .expect("reverse endpoints");
    assert!(
        mid_close.origin.x > from.origin.x && mid_close.origin.x < to.origin.x,
        "reverse pill moves rightward from header ({:?}) back toward side-panel row ({:?}), got {:?}",
        from.origin.x,
        to.origin.x,
        mid_close.origin.x
    );
    vcx.executor().advance_clock(Duration::from_millis(240));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "file tree reverse close settled");

    // Re-open alpha.rs, settle, then collapse the right panel and close -> pure boundary fallback!
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(&FileTreeEvent::OpenFile { path: alpha }, window, cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(350));
    settle(&mut vcx);

    app.update_in(&mut vcx, |app, _, cx| {
        app.toggle_right_panel(cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(350));
    settle(&mut vcx);

    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None,
        "closing with collapsed side panel degrades cleanly with no title bridge"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_none(),
            "no title-bridge-pill when side panel is collapsed"
        );
    });
}

#[gpui_kit::test]
fn github_list_bridges_closed_to_open_skips_in_place_and_handles_scrolled_out_fallback(
    cx: &mut TestAppContext,
) {
    let (_checkout, root, app, mut vcx, _stream) = setup_github_workspace(cx, 40);

    // Click issue #1 while document area is closed -> title bridge mounts immediately!
    vcx.update(|window, cx| {
        window.click("panel-github-item-1", cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        Some(BridgeDirection::Open),
        "GitHub row closed -> open starts Open title bridge"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_some(),
            "GitHub closed -> open mounts title-bridge-pill without waiting for detail load"
        );
        assert!(
            window.try_find("github-detail-document").is_some(),
            "GitHub document mounts immediately (loading state inside fading body)"
        );
    });
    assert_eq!(
        app.read_with(&vcx, |app, cx| {
            app.title_bridge_body_opacity(OverlayTop::Github, cx)
        }),
        0.0
    );

    // Mid-flight at 90ms: body fades in across 45%–100%.
    vcx.executor().advance_clock(Duration::from_millis(90));
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("title-bridge-pill").is_some());
    });
    let mid_op = app.read_with(&vcx, |app, cx| {
        app.title_bridge_body_opacity(OverlayTop::Github, cx)
    });
    assert!(
        mid_op > 0.0 && mid_op < 1.0,
        "GitHub body opacity ({mid_op}) fades across 45%–100%"
    );

    let wait_github_remotes = |vcx: &mut VisualTestContext| {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            vcx.update(|window, cx| {
                let _ = window.simulate_next_frame(cx);
                window.render_frame(cx);
            });
            vcx.background_executor.run_until_parked();
            let ready = app.read_with(vcx, |app, cx| {
                let scm = cx.try_global::<crate::ui::scm::data::ScmData>();
                !app.github.remotes.is_empty()
                    && app.github.remotes.iter().all(|(repo, r)| {
                        matches!(
                            r,
                            crate::ui::github::RemoteLookup::Ready { epoch, .. }
                                if scm.is_none_or(|s| *epoch == s.epoch(repo.host, &repo.root))
                        )
                    })
            });
            if ready {
                vcx.update(|window, cx| window.render_frame(cx));
                let still_ready = app.read_with(vcx, |app, _| {
                    !app.github
                        .remotes
                        .values()
                        .any(|r| matches!(r, crate::ui::github::RemoteLookup::Loading { .. }))
                });
                if still_ready {
                    return;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "GitHub remotes reload did not settle"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    // Settle open.
    vcx.executor().advance_clock(Duration::from_millis(240));
    vcx.run_until_parked();
    wait_github_remotes(&mut vcx);
    assert_settled_zero_frames(&mut vcx, "GitHub open bridge settled");

    // Click issue #2 while already open -> in-place update, NO title bridge!
    vcx.update(|window, cx| {
        window.click("panel-github-item-2", cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None,
        "GitHub open -> open click updates in place with zero title bridge"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("title-bridge-pill").is_none());
    });

    // Close while issue #2 is still visible -> reverse bridge!
    app.update_in(&mut vcx, |app, window, cx| {
        app.github_close_detail(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        Some(BridgeDirection::Close),
        "GitHub close with visible row reverses title bridge"
    );
    vcx.executor().advance_clock(Duration::from_millis(320));
    vcx.run_until_parked();
    wait_github_remotes(&mut vcx);
    assert_settled_zero_frames(&mut vcx, "GitHub reverse close settled");

    // Re-open issue #1, settle, then scroll list far down so row #1 is scrolled out of viewport.
    vcx.update(|window, cx| {
        window.click("panel-github-item-1", cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(320));
    wait_github_remotes(&mut vcx);
    settle(&mut vcx);

    app.update_in(&mut vcx, |app, _, cx| {
        let max_y = app.github.list_scroll.max_offset().y;
        app.github.list_scroll.set_offset(point(px(0.), -max_y));
        cx.notify();
    });
    settle(&mut vcx);

    // Close while row #1 is scrolled out of the side-panel viewport -> clean fallback, NO bridge!
    app.update_in(&mut vcx, |app, window, cx| {
        app.github_close_detail(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None,
        "closing when source GitHub row scrolled out of viewport must not fly off-screen"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("title-bridge-pill").is_none());
    });

    crate::ui::app::test_window::quiesce(&mut vcx, Some(&root));
}

#[gpui_kit::test]
fn browser_list_bridges_closed_to_open_skips_in_place_and_reverses_on_close(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, _stream, _tab_a, _tab_b) = setup_browser_workspace(cx);
    let row_a = "browser-list-row-web-bridge-a";
    let row_b = "browser-list-row-web-bridge-b";

    // Closed -> open from Browser side-panel list.
    vcx.update(|window, cx| {
        window.click(row_a, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        Some(BridgeDirection::Open),
        "Browser row closed -> open triggers Open title bridge"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_some(),
            "Browser closed -> open mounts title-bridge-pill"
        );
        assert!(
            window.try_find("browser-surface-anchor").is_some(),
            "Browser native WebView anchor mounts cleanly"
        );
    });

    // Settle open.
    vcx.executor().advance_clock(Duration::from_millis(320));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "Browser open bridge settled");

    // Click second Browser row while already open -> in-place update, zero bridge.
    vcx.update(|window, cx| {
        window.click(row_b, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None,
        "Browser open -> open click updates in place with zero title bridge"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("title-bridge-pill").is_none());
    });

    // Close Browser detail while row_b is visible -> reverse bridge!
    app.update_in(&mut vcx, |app, window, cx| {
        app.close_browser_detail(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        Some(BridgeDirection::Close),
        "Browser close with visible source row triggers reverse title bridge"
    );
    vcx.executor().advance_clock(Duration::from_millis(320));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "Browser reverse close settled");

    // Re-open row_a, switch side panel to Info tool (hiding Browser list), then close -> fallback!
    vcx.update(|window, cx| {
        window.click(row_a, cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(320));
    settle(&mut vcx);

    app.update_in(&mut vcx, |app, window, cx| {
        app.set_right_panel_tab(RightPanelTab::Info, window, cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(320));
    settle(&mut vcx);

    app.update_in(&mut vcx, |app, window, cx| {
        app.close_browser_detail(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None,
        "Browser close after switching away from Browser tool falls back cleanly"
    );
}

#[gpui_kit::test]
fn speed_tier_scaling_and_zero_frame_reduced_motion_parity(cx: &mut TestAppContext) {
    let (_dir, paths, app, mut vcx, _stream) = setup_file_tree_workspace(cx, &["alpha.rs"]);
    let alpha = paths[0].clone();

    // Snappy (0.5x -> 110ms): active at 60ms, settled by 120ms.
    set_motion(&mut vcx, MotionPreference::Snappy);
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(
            &FileTreeEvent::OpenFile {
                path: alpha.clone(),
            },
            window,
            cx,
        );
    });
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(60));
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_some(),
            "Snappy bridge (110ms) is still active at 60ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(60));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_none(),
            "Snappy bridge (110ms) has settled by 120ms"
        );
    });
    // Settle boundary slide and close cleanly before testing Fast.
    vcx.executor().advance_clock(Duration::from_millis(200));
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(200));
    settle(&mut vcx);

    // Fast (0.75x -> 165ms): active at 120ms, settled by 180ms.
    set_motion(&mut vcx, MotionPreference::Fast);
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(
            &FileTreeEvent::OpenFile {
                path: alpha.clone(),
            },
            window,
            cx,
        );
    });
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(120));
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_some(),
            "Fast bridge (165ms) is still active at 120ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(60));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_none(),
            "Fast bridge (165ms) has settled by 180ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(200));
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);

    // Off / Reduce: strictly 0 animation frames on both open and close.
    set_motion(&mut vcx, MotionPreference::Reduce);
    app.update_in(&mut vcx, |app, window, cx| {
        app.on_file_tree_event(&FileTreeEvent::OpenFile { path: alpha }, window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_none(),
            "Off/Reduce never mounts title-bridge-pill on open"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Off/Reduce schedules 0 animation frames on open"
        );
    });
    assert_eq!(
        app.read_with(&vcx, |app, cx| {
            app.title_bridge_body_opacity(OverlayTop::Code, cx)
        }),
        1.0
    );

    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        app.read_with(&vcx, |app, _| app.title_bridge.active_direction()),
        None,
        "Off/Reduce never starts a reverse title bridge on close"
    );
    assert!(
        app.read_with(&vcx, |app, _| app.document_boundary_slide().is_none()),
        "Off/Reduce never starts a document boundary slide on close"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("title-bridge-pill").is_none(),
            "Off/Reduce never mounts title-bridge-pill on close"
        );
        // Drain any non-animation focus/layout callback from returning focus to the terminal.
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Off/Reduce schedules 0 animation frames on close"
        );
    });
}
