use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;

use super::{BrowserCommand, BrowserEvent, PageStatus, RouteState};
use crate::ui::app::LyrelApp;
use crate::ui::app::test_window::harness_with_tabs;

/// The page the current tab's Browser detail fronts, if one is raised.
fn active_web(app: &LyrelApp) -> Option<String> {
    app.active_browser_detail().map(str::to_string)
}

#[gpui_kit::test]
fn a_new_blank_page_keeps_its_first_submitted_address(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_web_page("about:blank", None, cx);
        app.focus_browser_address(window, cx);
    });
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        let address = &app.browser_chrome.as_ref().unwrap().input;
        address.update(cx, |input, cx| {
            input.set_value("http://localhost:5173/preview", window, cx);
        });
    });
    vcx.update(|window, cx| window.press("enter", cx));
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.tool_layout().web_tabs[0].address,
            "http://localhost:5173/preview"
        );
    });
}

#[gpui_kit::test]
fn browser_tabs_select_independent_surfaces_and_drop_closed_popups(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    let (first, second) = app.update_in(&mut vcx, |app, _, cx| {
        app.right_panel_width.set(460.);
        app.open_web_page("https://example.test/first", None, cx);
        let first = active_web(app).expect("the new page is the front detail");
        app.attach_test_browser_surface(&first, cx);
        app.browser_reload(&first, cx);

        app.on_browser_event(
            &first,
            BrowserEvent::NewWindow {
                url: "https://example.test/second".into(),
            },
            cx,
        );
        let second = active_web(app).expect("the sibling page is the front detail");
        assert_ne!(first, second);
        app.attach_test_browser_surface(&second, cx);
        app.browser_forward(&second, cx);
        assert_eq!(
            app.browser_surface_commands(&first),
            [BrowserCommand::Reload]
        );
        assert_eq!(
            app.browser_surface_commands(&second),
            [BrowserCommand::Forward]
        );
        (first, second)
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        let list = window.find("browser-list").bounds();
        let second_row = window.find(format!("browser-list-row-{second}"));
        assert!(list.contains(&second_row.bounds().center()));
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app
            .active_browser_detail()
            .map(str::to_string)),
        Some(second.clone()),
        "the sibling page is the raised row in the list and the front detail"
    );

    app.update_in(&mut vcx, |app, window, cx| {
        app.close_right_panel_web_tab(second.clone(), window, cx);
        app.on_browser_event(
            &second,
            BrowserEvent::NewWindow {
                url: "https://example.test/stale".into(),
            },
            cx,
        );
        assert_eq!(active_web(app).as_deref(), Some(first.as_str()));
        assert!(app.browser_surface_commands(&second).is_empty());
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        let list = window.find("browser-list").bounds();
        let first_row = window.find(format!("browser-list-row-{first}"));
        assert!(list.contains(&first_row.bounds().center()));
        assert!(
            window
                .try_find(format!("browser-list-row-{second}"))
                .is_none()
        );
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app
            .active_browser_detail()
            .map(str::to_string)),
        Some(first.clone()),
        "closing the front page raises its right-then-left neighbour"
    );
}

use std::sync::{Arc, Mutex};

use lyrel_core::core::session::{PreviewSourceState, RemoteRef, RemoteTarget, WorkspaceId};
use crate::legacy_terminal::route::ForwardRoute;
use lyrel_ui_base::session::WorkspaceStore;

use super::route::{BrowserForwardVerifier, ForwardVerifier};

/// The agreed test seam: the browser's real verification path, with the
/// daemon's forward replaced by a recording answer. Tests switch the answer
/// between an endpoint, a changed endpoint and a loss.
struct RecordingVerifier {
    answer: Mutex<Result<u16, String>>,
    calls: Mutex<Vec<(String, u16)>>,
}

impl RecordingVerifier {
    fn new(answer: Result<u16, String>) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(answer),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn answer(&self, answer: Result<u16, String>) {
        *self.answer.lock().unwrap() = answer;
    }

    fn calls(&self) -> Vec<(String, u16)> {
        self.calls.lock().unwrap().clone()
    }
}

impl ForwardVerifier for RecordingVerifier {
    fn verify(
        &self,
        _route: &ForwardRoute,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<u16, String> {
        self.calls
            .lock()
            .unwrap()
            .push((remote_host.to_string(), remote_port));
        self.answer.lock().unwrap().clone()
    }
}

fn remote_host(cx: &mut TestAppContext) -> RemoteRef {
    let target = RemoteTarget::Direct {
        user: "dev".into(),
        host: "remote.test".into(),
        port: 22,
    };
    let host = RemoteRef::new(target, WorkspaceId::new());
    cx.update(|cx| {
        WorkspaceStore::init(cx);
        let client = WorkspaceStore::claim_remote(cx, host.clone());
        assert_ne!(client, host.workspace);
    });
    host
}

fn settle(vcx: &mut gpui_kit::VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(
            crate::ui::motion::PANEL_SLIDE_MS + 40,
        ));
    for _ in 0..2 {
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
    }
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn a_host_bound_page_verifies_before_load_and_keeps_the_host_address(cx: &mut TestAppContext) {
    let host = remote_host(cx);
    let verifier = RecordingVerifier::new(Ok(53124));
    cx.update(|cx| {
        cx.set_global(BrowserForwardVerifier(verifier.clone()));
    });
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    let tab_id = app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page("http://localhost:3000/app", Some(host.clone()), cx);
        active_web(app).expect("the page is the front detail")
    });
    settle(&mut vcx);
    let viewport = vcx.update(|window, _| window.find("browser-surface-anchor").bounds());
    assert!(viewport.size.height > gpui_kit::px(100.));
    assert_eq!(
        app.read_with(&vcx, |app, _| app.right_panel.web_pages[&tab_id].bounds),
        Some(viewport),
        "the native surface fills the browser viewport"
    );

    assert_eq!(
        verifier.calls(),
        [("localhost".to_string(), 3000)],
        "the route is verified through the Host before anything loads"
    );
    assert_eq!(
        app.read_with(&vcx, |app, _| app.browser_surface_commands(&tab_id)),
        [
            BrowserCommand::SetRouteGuard {
                guard: super::surface::RouteGuard::Origin("http://127.0.0.1:53124".into()),
            },
            BrowserCommand::Navigate {
                url: "http://127.0.0.1:53124/app".into(),
            },
        ],
        "the surface only ever sees the verified endpoint"
    );
    app.read_with(&vcx, |app, _| {
        let page = app.right_panel.web_pages.get(&tab_id).expect("a live page");
        assert_eq!(page.display_url, "http://localhost:3000/app");
        assert!(matches!(page.route, RouteState::Verified(_)));
        assert_eq!(
            app.web_tab(&tab_id).expect("the tab").address,
            "http://localhost:3000/app",
            "the original address is the tab's identity"
        );
    });
}

#[gpui_kit::test]
fn a_lost_forward_blocks_the_stale_port_and_reconnects_explicitly(cx: &mut TestAppContext) {
    let host = remote_host(cx);
    let verifier = RecordingVerifier::new(Ok(53124));
    cx.update(|cx| {
        cx.set_global(BrowserForwardVerifier(verifier.clone()));
    });
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    let tab_id = app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page("http://localhost:3000/app", Some(host.clone()), cx);
        active_web(app).expect("the page is the front detail")
    });
    settle(&mut vcx);

    // The forward dies. A reload must not send the old local port to the
    // surface: verification runs first and fails visibly.
    verifier.answer(Err("the workspace is not connected".into()));
    app.update_in(&mut vcx, |app, _, cx| {
        app.on_browser_event(
            &tab_id,
            super::BrowserEvent::LoadFailed {
                url: "http://127.0.0.1:53124/app".into(),
                message: "the forward is gone".into(),
            },
            cx,
        );
        app.browser_reload(&tab_id, cx);
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, _| {
        let page = app.right_panel.web_pages.get(&tab_id).expect("a live page");
        assert!(
            matches!(page.status, PageStatus::RouteUnverified(_)),
            "a lost forward is an explicit state, not a blank page"
        );
        assert!(matches!(page.route, RouteState::Lost { .. }));
        assert_eq!(page.display_url, "http://localhost:3000/app");
        assert_eq!(
            app.browser_surface_commands(&tab_id)
                .iter()
                .filter(|command| matches!(command, BrowserCommand::Navigate { url } if url.contains("53124")))
                .count(),
            1,
            "the only navigate to the old endpoint is the one made before it was lost"
        );
    });

    // Reconnect is explicit and lands on the new endpoint; the address bar
    // keeps the Host's spelling.
    verifier.answer(Ok(54001));
    app.update_in(&mut vcx, |app, _, cx| app.browser_reconnect(&tab_id, cx));
    settle(&mut vcx);
    let commands = app.read_with(&vcx, |app, _| app.browser_surface_commands(&tab_id));
    assert_eq!(
        commands.last(),
        Some(&BrowserCommand::Navigate {
            url: "http://127.0.0.1:54001/app".into(),
        })
    );
    app.read_with(&vcx, |app, _| {
        let page = app.right_panel.web_pages.get(&tab_id).expect("a live page");
        assert_eq!(page.display_url, "http://localhost:3000/app");
        assert!(matches!(page.route, RouteState::Verified(_)));
    });
    assert_eq!(
        verifier.calls(),
        [
            ("localhost".to_string(), 3000),
            ("localhost".to_string(), 3000),
            ("localhost".to_string(), 3000),
        ],
        "every load and the reconnect verify the route again"
    );
}

#[gpui_kit::test]
fn a_direct_address_supersedes_a_pending_host_forward(cx: &mut TestAppContext) {
    let host = remote_host(cx);
    let verifier = RecordingVerifier::new(Ok(53124));
    cx.update(|cx| cx.set_global(BrowserForwardVerifier(verifier.clone())));
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    let first = "https://example.test/start";
    let next = "https://example.test/next";
    let tab = app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page(first, Some(host), cx);
        active_web(app).unwrap()
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.browser_surface_commands(&tab),
            [
                BrowserCommand::SetRouteGuard {
                    guard: super::surface::RouteGuard::DenyLoopback
                },
                BrowserCommand::Navigate { url: first.into() },
            ]
        );
    });
    app.update_in(&mut vcx, |app, _, cx| {
        app.navigate_web_tab(&tab, "http://localhost:3000/old", cx);
        app.navigate_web_tab(&tab, next, cx);
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.browser_surface_commands(&tab).last(),
            Some(&BrowserCommand::Navigate { url: next.into() })
        );
    });
}

// --- Agent previews and explicit feedback (#393) ---

use std::time::{Duration, Instant};

use crate::daemon::protocol::ClientMsg;

fn take_inputs(stream: &mut crate::daemon::transport::Stream) -> Vec<Vec<u8>> {
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let mut inputs = Vec::new();
    loop {
        match ClientMsg::read(stream) {
            Ok(ClientMsg::Input(bytes)) => inputs.push(bytes),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    inputs
}

fn wait_for_inputs(
    vcx: &mut gpui_kit::VisualTestContext,
    stream: &mut crate::daemon::transport::Stream,
    what: &str,
) -> Vec<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        vcx.background_executor.run_until_parked();
        let inputs = take_inputs(stream);
        if !inputs.is_empty() {
            return inputs;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: no prompt reached the pane"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn an_agent_preview_reveals_and_selects_without_moving_terminal_focus(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    settle(&mut vcx);
    let scratch = tempfile::tempdir().unwrap();
    let scratch = scratch.path().to_string_lossy().into_owned();
    let (focused, first) = app.update_in(&mut vcx, |app, window, cx| {
        app.focus_active(window, cx);
        let focused = window.focused(cx).expect("terminal content owns focus");
        app.reveal_agent_preview(
            app.workspace,
            1,
            "http://localhost:5173/app",
            None,
            &scratch,
            cx,
        )
        .expect("a local preview is eligible");
        let first = active_web(app).expect("the preview is the front detail");
        assert!(app.right_panel_visible, "the panel reveals for the preview");
        (focused, first)
    });
    assert_eq!(
        vcx.update(|window, cx| window.focused(cx)),
        Some(focused),
        "revealing a preview never takes the terminal keyboard"
    );
    app.read_with(&vcx, |app, _| {
        let tab = app.web_tab(&first).expect("the tab exists");
        assert_eq!(tab.address, "http://localhost:5173/app");
        assert_eq!(
            tab.source,
            Some(PreviewSourceState {
                workspace: app.workspace,
                pane: 1,
                scratch: scratch.clone(),
            })
        );
    });

    // Move the Side Panel to a tool, then have the same agent pane request
    // again: the existing preview is selected, not merely rewritten in place.
    app.update_in(&mut vcx, |app, window, cx| {
        app.set_right_panel_tab(lyrel_core::core::config::RightPanelTab::Info, window, cx);
    });
    app.read_with(&vcx, |app, _| {
        assert!(
            app.tool_layout().active == lyrel_core::core::config::RightPanelTab::Info,
            "the test really left the preview"
        );
    });

    // A second request from the same agent pane reuses its preview tab and
    // moves that page rather than piling up tabs.
    app.update_in(&mut vcx, |app, _window, cx| {
        app.reveal_agent_preview(
            app.workspace,
            1,
            "http://localhost:5173/next",
            None,
            &scratch,
            cx,
        )
        .expect("the same pane may move its preview");
    });
    app.read_with(&vcx, |app, _| {
        let layout = app.tool_layout();
        let web: Vec<_> = layout.web_tabs.iter().map(|tab| tab.id.clone()).collect();
        assert_eq!(
            web,
            std::slice::from_ref(&first),
            "one preview tab per agent pane"
        );
        assert_eq!(
            layout.active,
            lyrel_core::core::config::RightPanelTab::Browser,
            "a repeated request selects the Browser tool"
        );
        assert_eq!(
            app.active_browser_detail().map(str::to_string),
            Some(first.clone()),
            "a repeated request raises the existing preview's detail"
        );
        assert!(layout.open, "the panel stays revealed");
        assert_eq!(
            app.web_tab(&first).expect("the tab").address,
            "http://localhost:5173/next"
        );
    });
}

#[gpui_kit::test]
fn an_explicit_share_writes_the_screenshot_and_prompts_the_original_pane(cx: &mut TestAppContext) {
    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    settle(&mut vcx);
    let scratch = tempfile::tempdir().unwrap();
    let tab = app.update_in(&mut vcx, |app, _window, cx| {
        app.reveal_agent_preview(
            app.workspace,
            1,
            "http://localhost:5173/app",
            None,
            &scratch.path().to_string_lossy(),
            cx,
        )
        .expect("the preview opens");
        let tab = active_web(app).expect("selected");
        app.attach_test_browser_surface(&tab, cx);
        tab
    });
    let request = app.update_in(&mut vcx, |app, window, cx| {
        app.browser_preview_feedback_open(&tab, window, cx);
        let input = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .input
            .clone();
        input.update(cx, |state, cx| {
            state.set_value("make the hero blue", window, cx);
        });
        app.browser_preview_feedback_send(&tab, window, cx);
        app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .pending_capture
            .as_ref()
            .expect("the explicit send asked for a screenshot")
            .request
    });
    assert!(
        app.read_with(&vcx, |app, _| app.browser_surface_commands(&tab))
            .contains(&BrowserCommand::Capture { request }),
        "the share captures through the surface command path"
    );
    let inputs = wait_for_inputs(&mut vcx, &mut streams[0], "the share");
    let prompt = String::from_utf8(inputs.concat()).expect("the prompt is UTF-8");
    assert!(prompt.contains("make the hero blue"), "{prompt}");
    assert!(prompt.contains("Screenshot (PNG)"), "{prompt}");
    assert!(prompt.contains("preview-1-"), "{prompt}");

    // The bytes the native surface answers with are what reach the Host.
    let written = std::fs::read_dir(scratch.path())
        .expect("the scratch directory exists")
        .filter_map(Result::ok)
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "png"))
        .expect("the screenshot was written")
        .path();
    assert_eq!(
        std::fs::read(&written).unwrap(),
        super::surface::test_support::CAPTURED_PNG,
        "the file is the captured PNG, not a re-encoded copy"
    );
    let written = written.to_string_lossy().into_owned();
    assert!(prompt.contains(&written), "the pane is told the exact path");
    app.read_with(&vcx, |app, _| {
        let feedback = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer stays open");
        assert!(feedback.error.is_none(), "{:?}", feedback.error);
        assert!(feedback.notice.is_some(), "the sent state is visible");
    });
}

#[gpui_kit::test]
fn a_stale_capture_answer_never_consumes_a_newer_share(cx: &mut TestAppContext) {
    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    settle(&mut vcx);
    let scratch = tempfile::tempdir().unwrap();
    let scratch_path = scratch.path().to_string_lossy().into_owned();
    let (tab, first, second) = app.update_in(&mut vcx, |app, window, cx| {
        app.reveal_agent_preview(
            app.workspace,
            1,
            "http://localhost:5173/app",
            None,
            &scratch_path,
            cx,
        )
        .expect("the preview opens");
        let tab = active_web(app).expect("selected");
        app.attach_test_browser_surface(&tab, cx);
        app.browser_preview_feedback_open(&tab, window, cx);
        let input = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .input
            .clone();
        input.update(cx, |state, cx| state.set_value("first", window, cx));
        app.browser_preview_feedback_send(&tab, window, cx);
        let first = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .pending_capture
            .as_ref()
            .expect("the first share is waiting")
            .request;
        app.browser_preview_feedback_cancel(&tab, cx);
        app.browser_preview_feedback_open(&tab, window, cx);
        input.update(cx, |state, cx| state.set_value("second", window, cx));
        app.browser_preview_feedback_send(&tab, window, cx);
        let second = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .pending_capture
            .as_ref()
            .expect("the second share is waiting")
            .request;
        assert_ne!(first, second);
        (tab, first, second)
    });

    app.update_in(&mut vcx, |app, _window, cx| {
        app.preview_capture_ready(
            &tab,
            first,
            super::surface::test_support::CAPTURED_PNG.to_vec(),
            cx,
        );
        let feedback = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists");
        assert!(feedback.pending, "the newer share is still waiting");
        assert_eq!(
            feedback.pending_capture.as_ref().map(|job| job.request),
            Some(second),
            "a stale answer must not consume the newer pending request"
        );
        assert!(feedback.error.is_none(), "{:?}", feedback.error);
    });

    // Nothing was delivered by the stale or the cancelled request.
    app.update_in(&mut vcx, |app, _window, cx| {
        app.browser_preview_feedback_cancel(&tab, cx);
    });
    settle(&mut vcx);
    assert!(
        take_inputs(&mut streams[0]).is_empty(),
        "neither cancelled request reached the pane"
    );
}

#[gpui_kit::test]
fn a_cancelled_share_never_reaches_the_pane_after_its_write(cx: &mut TestAppContext) {
    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    settle(&mut vcx);
    let scratch = tempfile::tempdir().unwrap();
    let scratch_path = scratch.path().to_string_lossy().into_owned();
    let (tab, request) = app.update_in(&mut vcx, |app, window, cx| {
        app.reveal_agent_preview(
            app.workspace,
            1,
            "http://localhost:5173/app",
            None,
            &scratch_path,
            cx,
        )
        .expect("the preview opens");
        let tab = active_web(app).expect("selected");
        app.attach_test_browser_surface(&tab, cx);
        app.browser_preview_feedback_open(&tab, window, cx);
        let input = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .input
            .clone();
        input.update(cx, |state, cx| state.set_value("cancel me", window, cx));
        app.browser_preview_feedback_send(&tab, window, cx);
        let request = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .pending_capture
            .as_ref()
            .expect("the share is waiting")
            .request;
        app.preview_capture_ready(
            &tab,
            request,
            super::surface::test_support::CAPTURED_PNG.to_vec(),
            cx,
        );
        assert!(
            app.right_panel.web_pages[&tab]
                .feedback
                .as_ref()
                .expect("the composer exists")
                .pending,
            "the request stays pending through the Host write"
        );
        app.browser_preview_feedback_cancel(&tab, cx);
        (tab, request)
    });
    assert!(request > 0);

    // Wait for the write itself, then give the landing callback a chance to
    // run: it must find the share cancelled and deliver nothing.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        vcx.background_executor.run_until_parked();
        let wrote = std::fs::read_dir(scratch.path())
            .map(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    entry
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "png")
                })
            })
            .unwrap_or(false);
        if wrote {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the screenshot write never finished"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..20 {
        vcx.background_executor.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        take_inputs(&mut streams[0]).is_empty(),
        "a cancelled share never reaches the pane, even after its screenshot was written"
    );
    app.read_with(&vcx, |app, _| {
        let feedback = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer stays open");
        assert!(!feedback.pending, "nothing is left waiting");
        assert!(
            feedback.notice.is_none(),
            "a cancelled share never reports success"
        );
        assert!(
            feedback.error.is_none(),
            "a cancelled share is not a failure: {:?}",
            feedback.error
        );
    });
}

#[gpui_kit::test]
fn a_restored_preview_has_no_sendable_source(cx: &mut TestAppContext) {
    use lyrel_core::core::config::RightPanelTab;
    use lyrel_core::core::config::RightPanelTab::{Browser, Info};
    use lyrel_core::core::session::{
        TabEntryState, TabSelectionState, ToolLayoutState, WebTabState, WindowView, WindowViews,
    };

    let workspace = WorkspaceId::new();
    let state = ToolLayoutState {
        version: ToolLayoutState::CURRENT_VERSION,
        order: vec![
            TabEntryState::Tool(Info),
            TabEntryState::Tool(Browser),
            TabEntryState::Web(WebTabState {
                id: "web-preview".into(),
                address: "http://localhost:5173/app".into(),
                host: None,
                title: String::new(),
                html_path: None,
            }),
        ],
        active: TabSelectionState::Tool(Browser),
        last_used: RightPanelTab::Info,
        open: true,
    };
    cx.update(|cx| {
        WorkspaceStore::install_for_test(
            cx,
            WindowViews {
                views: vec![WindowView {
                    id: workspace,
                    tool_layout: Some(state),
                    ..WindowView::default()
                }],
                active: Some(workspace),
            },
        );
    });
    let (app, mut vcx) = crate::ui::app::test_window::harness_on_workspace(cx, workspace);
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        let layout = app.tool_layout();
        assert_eq!(
            layout.active,
            RightPanelTab::Browser,
            "the Browser tool restores to the front"
        );
        let tab = app.web_tab("web-preview").expect("the restored preview");
        assert_eq!(tab.address, "http://localhost:5173/app");
        assert!(
            tab.source.is_none(),
            "a restored preview has no remembered pane to send to"
        );
        assert!(
            app.agent_preview_source_label(&tab, cx).is_none(),
            "no source chip is shown without a live request"
        );
        app.browser_preview_feedback_open("web-preview", window, cx);
        assert!(
            app.right_panel
                .web_pages
                .get("web-preview")
                .and_then(|page| page.feedback.as_ref())
                .is_none(),
            "a restored preview offers no share composer"
        );
        app.browser_preview_feedback_send("web-preview", window, cx);
        assert!(
            app.browser_surface_commands("web-preview").is_empty(),
            "a restored preview never captures anything"
        );
    });
}

#[gpui_kit::test]
fn a_missing_source_pane_refuses_the_share_visibly(cx: &mut TestAppContext) {
    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    settle(&mut vcx);
    let scratch = tempfile::tempdir().unwrap();
    let tab = app.update_in(&mut vcx, |app, _window, cx| {
        app.reveal_agent_preview(
            app.workspace,
            9,
            "http://localhost:5173/app",
            None,
            &scratch.path().to_string_lossy(),
            cx,
        )
        .expect("the preview itself may open");
        let tab = active_web(app).expect("selected");
        app.attach_test_browser_surface(&tab, cx);
        tab
    });
    app.update_in(&mut vcx, |app, window, cx| {
        assert!(
            app.agent_preview_source_label(&app.web_tab(&tab).unwrap(), cx)
                .is_some_and(|label| label.contains("closed") || label.contains("已关闭")),
            "the closed source is visible before any click"
        );
        app.browser_preview_feedback_open(&tab, window, cx);
        app.browser_preview_feedback_send(&tab, window, cx);
        let feedback = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists");
        assert!(feedback.error.is_some(), "the refusal is visible");
        assert!(!feedback.pending, "nothing is left waiting");
        assert!(
            app.browser_surface_commands(&tab).is_empty(),
            "a share with no live source never reaches the capture command"
        );
    });
    assert!(
        take_inputs(&mut streams[0]).is_empty(),
        "the missing pane receives nothing"
    );
}

#[gpui_kit::test]
fn a_same_numbered_pane_on_another_route_never_steals_the_share(cx: &mut TestAppContext) {
    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    settle(&mut vcx);
    let scratch = tempfile::tempdir().unwrap();
    let scratch_path = scratch.path().to_string_lossy().into_owned();
    let (tab, mut other_stream) = app.update_in(&mut vcx, |app, window, cx| {
        // A pane from another route reuses the original pane's number and
        // sits in front of it: the share must still resolve the original.
        let (other, other_stream) = crate::legacy_terminal::view::quiet_test_pane(1, window, cx);
        other.update(cx, |view, _| {
            view.set_workspace(Some(crate::legacy_terminal::route::PaneWorkspace {
                workspace: WorkspaceId::new(),
                target: RemoteTarget::Direct {
                    user: "dev".into(),
                    host: "elsewhere.test".into(),
                    port: 22,
                },
                spec: None,
                label: None,
                resize_echo: false,
            }));
        });
        LyrelApp::watch_terminal(&other, window, cx);
        app.tabs.insert(
            0,
            crate::ui::tab::Tab::new(crate::ui::pane::Pane::leaf(
                crate::ui::pane::PaneSlot::Ready(other),
            )),
        );
        app.reveal_agent_preview(
            app.workspace,
            1,
            "http://localhost:5173/app",
            None,
            &scratch_path,
            cx,
        )
        .expect("the preview opens");
        let tab = active_web(app).expect("selected");
        app.attach_test_browser_surface(&tab, cx);
        (tab, other_stream)
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.browser_preview_feedback_open(&tab, window, cx);
        let input = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer exists")
            .input
            .clone();
        input.update(cx, |state, cx| {
            state.set_value("make the hero blue", window, cx);
        });
        app.browser_preview_feedback_send(&tab, window, cx);
        assert!(
            app.browser_surface_commands(&tab)
                .iter()
                .any(|command| matches!(command, BrowserCommand::Capture { .. })),
            "the share captures through the surface command path"
        );
    });
    let inputs = wait_for_inputs(&mut vcx, &mut streams[0], "the share");
    let prompt = String::from_utf8(inputs.concat()).expect("the prompt is UTF-8");
    assert!(prompt.contains("make the hero blue"), "{prompt}");
    settle(&mut vcx);
    assert!(
        take_inputs(&mut other_stream).is_empty(),
        "the same-numbered pane on another route receives nothing"
    );
    app.read_with(&vcx, |app, _| {
        let feedback = app.right_panel.web_pages[&tab]
            .feedback
            .as_ref()
            .expect("the composer stays open");
        assert!(feedback.error.is_none(), "{:?}", feedback.error);
        assert!(feedback.notice.is_some(), "the sent state is visible");
    });
}

#[gpui_kit::test]
fn a_remote_preview_inherits_the_windows_verified_host_binding(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(WorkspaceStore::init);
    let target = RemoteTarget::Direct {
        user: "dev".into(),
        host: "remote.test".into(),
        port: 22,
    };
    let view = cx.update(|cx| {
        WorkspaceStore::claim_remote(cx, RemoteRef::new(target.clone(), WorkspaceId::new()))
    });
    let host = cx
        .update(|cx| WorkspaceStore::remote_ref(cx, view))
        .expect("the claimed view keeps its route");
    let (app, mut vcx) = crate::ui::app::test_window::harness_on_workspace(cx, view);
    let scratch = tempfile::tempdir().unwrap();
    let tab = app.update_in(&mut vcx, |app, _window, cx| {
        app.reveal_agent_preview(
            host.workspace,
            7,
            "http://localhost:3000/app",
            None,
            &scratch.path().to_string_lossy(),
            cx,
        )
        .expect("a remote preview resolves through the window's own route");
        app.tool_layout().web_tabs[0].id.clone()
    });
    app.read_with(&vcx, |app, _| {
        let tab = app.web_tab(&tab).expect("the preview tab");
        assert_eq!(
            tab.host.as_ref(),
            Some(&host),
            "the event can never substitute another Host"
        );
        assert_eq!(
            tab.source.expect("the source identity").workspace,
            host.workspace
        );
    });
}

#[gpui_kit::test]
fn a_preview_url_that_breaks_the_surface_policy_never_opens(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    let err = app
        .update_in(&mut vcx, |app, _window, cx| {
            app.reveal_agent_preview(
                app.workspace,
                1,
                "file:///etc/passwd",
                None,
                "/tmp/lyrel/previews",
                cx,
            )
        })
        .expect_err("a local file is not a preview");
    assert!(err.contains("http(s)"), "{err}");
    app.read_with(&vcx, |app, _| {
        assert!(
            app.tool_layout().web_tabs.is_empty(),
            "the denied route never grew a page"
        );
    });
}

fn remote_terminal_harness(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::Entity<LyrelApp>,
    gpui_kit::VisualTestContext,
    RemoteRef,
    gpui_kit::Entity<crate::legacy_terminal::view::TerminalView>,
    crate::daemon::transport::Stream,
) {
    use crate::ui::pane::{Pane, PaneSlot};
    use crate::ui::tab::Tab;
    use crate::legacy_terminal::view::quiet_test_pane;

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(WorkspaceStore::init);
    let target = RemoteTarget::Direct {
        user: "dev".into(),
        host: "remote.test".into(),
        port: 22,
    };
    let client_workspace = cx
        .update(|cx| WorkspaceStore::claim_remote(cx, RemoteRef::new(target, WorkspaceId::new())));
    let host = cx
        .update(|cx| WorkspaceStore::remote_ref(cx, client_workspace))
        .expect("claimed remote workspace");
    let (app, mut vcx) = crate::ui::app::test_window::harness_on_workspace(cx, client_workspace);
    let (pane, stream) = app.update_in(&mut vcx, |app, window, cx| {
        let (view, stream) = quiet_test_pane(1, window, cx);
        let pane_ws = crate::ui::remote_workspace::pane_workspace_for(cx, client_workspace);
        view.update(cx, |v, _| v.set_workspace(pane_ws));
        LyrelApp::watch_terminal(&view, window, cx);
        app.tabs
            .push(Tab::new(Pane::leaf(PaneSlot::Ready(view.clone()))));
        app.tabs.select(0);
        cx.notify();
        (view, stream)
    });
    vcx.background_executor.run_until_parked();
    (app, vcx, host, pane, stream)
}

#[gpui_kit::test]
fn terminal_url_requests_route_by_destination_and_reuse_existing_tabs(cx: &mut TestAppContext) {
    use lyrel_ui_base::web_preview::{OpenWebPageRequested, WebOpenDestination};

    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    let local_pane = app.read_with(&vcx, |app, _| {
        app.tabs[0]
            .pane
            .first_leaf()
            .unwrap()
            .terminal()
            .unwrap()
            .clone()
    });
    app.update_in(&mut vcx, |_, _, cx| {
        local_pane.update(cx, |_, cx| {
            cx.emit(OpenWebPageRequested {
                address: "https://example.com/local".into(),
                destination: WebOpenDestination::Browser,
            });
        });
    });
    settle(&mut vcx);

    let first_id = app.read_with(&vcx, |app, _| {
        let layout = app.tool_layout();
        assert_eq!(layout.web_tabs.len(), 1);
        assert_eq!(layout.web_tabs[0].address, "https://example.com/local");
        assert!(layout.web_tabs[0].host.is_none());
        assert_eq!(
            layout.active,
            lyrel_core::core::config::RightPanelTab::Browser
        );
        active_web(app).expect("first tab is front")
    });

    app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page("https://example.com/other", None, cx);
        assert_eq!(app.tool_layout().web_tabs.len(), 2);
        assert_ne!(active_web(app).as_deref(), Some(first_id.as_str()));

        local_pane.update(cx, |_, cx| {
            cx.emit(OpenWebPageRequested {
                address: "HTTPS://EXAMPLE.COM/local".into(),
                destination: WebOpenDestination::Browser,
            });
        });
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.tool_layout().web_tabs.len(),
            2,
            "reopening an existing URL must not create a duplicate tab"
        );
        assert_eq!(
            active_web(app).as_deref(),
            Some(first_id.as_str()),
            "reopening focuses the existing tab"
        );
    });

    app.update_in(&mut vcx, |_, _, cx| {
        local_pane.update(cx, |_, cx| {
            cx.emit(OpenWebPageRequested {
                address: "http://localhost:3000/local".into(),
                destination: WebOpenDestination::SystemBrowser,
            });
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("http://localhost:3000/local")
    );

    let verifier = RecordingVerifier::new(Ok(54321));
    cx.update(|cx| {
        cx.set_global(BrowserForwardVerifier(verifier.clone()));
    });
    let (remote_app, mut remote_vcx, host, remote_pane, _stream) = remote_terminal_harness(cx);
    remote_app.update_in(&mut remote_vcx, |_, _, cx| {
        remote_pane.update(cx, |_, cx| {
            cx.emit(OpenWebPageRequested {
                address: "http://localhost:3000/app".into(),
                destination: WebOpenDestination::Browser,
            });
        });
    });
    settle(&mut remote_vcx);

    let remote_tab_id = remote_app.read_with(&remote_vcx, |app, _| {
        let layout = app.tool_layout();
        assert_eq!(layout.web_tabs.len(), 1);
        assert_eq!(layout.web_tabs[0].host.as_ref(), Some(&host));
        assert_eq!(layout.web_tabs[0].address, "http://localhost:3000/app");
        active_web(app).expect("remote tab is front")
    });
    assert_eq!(verifier.calls(), [("localhost".to_string(), 3000)]);
    assert_eq!(
        remote_app.read_with(&remote_vcx, |app, _| {
            app.browser_surface_commands(&remote_tab_id)
        }),
        [
            BrowserCommand::SetRouteGuard {
                guard: super::surface::RouteGuard::Origin("http://127.0.0.1:54321".into()),
            },
            BrowserCommand::Navigate {
                url: "http://127.0.0.1:54321/app".into(),
            },
        ]
    );

    remote_app.update_in(&mut remote_vcx, |_, _, cx| {
        remote_pane.update(cx, |_, cx| {
            cx.emit(OpenWebPageRequested {
                address: "http://localhost:3000/app".into(),
                destination: WebOpenDestination::Browser,
            });
        });
    });
    settle(&mut remote_vcx);
    remote_app.read_with(&remote_vcx, |app, _| {
        assert_eq!(app.tool_layout().web_tabs.len(), 1);
    });

    remote_app.update_in(&mut remote_vcx, |_, _, cx| {
        remote_pane.update(cx, |_, cx| {
            cx.emit(OpenWebPageRequested {
                address: "http://localhost:4000/api".into(),
                destination: WebOpenDestination::SystemBrowser,
            });
        });
    });
    remote_vcx.run_until_parked();
    assert_eq!(
        verifier.calls(),
        [
            ("localhost".to_string(), 3000),
            ("localhost".to_string(), 4000),
        ]
    );
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("http://127.0.0.1:54321/api")
    );
}

#[gpui_kit::test]
fn info_panel_ports_open_in_browser_by_default_and_system_browser_on_shift_or_menu(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestEventExt as _;
    use gpui_kit::{Modifiers, MouseButton};
    use lyrel_core::core::config::RightPanelTab;
    use lyrel_core::daemon::protocol::{PaneProcs, PortEntry};
    use lyrel_ui_base::i18n::{L10nKey, t};

    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    let pane_id = app.read_with(&vcx, |app, cx| {
        app.tabs[0]
            .pane
            .first_leaf()
            .unwrap()
            .terminal()
            .unwrap()
            .read(cx)
            .pane_id
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.right_panel.procs_pane = Some(pane_id);
        app.right_panel.procs_loading = true;
        app.right_panel.procs = Some(PaneProcs {
            ports: vec![PortEntry {
                port: 3000,
                pid: 101,
                name: "vite".into(),
                addr: "127.0.0.1".into(),
            }],
            ..Default::default()
        });
        app.set_right_panel_tab(RightPanelTab::Info, window, cx);
    });
    settle(&mut vcx);

    vcx.update(|window, cx| {
        let open_btn = window.find(("panel-port-open", 0usize)).bounds().center();
        window.pointer_move(open_btn, None, cx);
        window.pointer_down(open_btn, MouseButton::Left, cx);
        window.pointer_up(open_btn, MouseButton::Left, cx);
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, _| {
        let layout = app.tool_layout();
        assert_eq!(layout.web_tabs.len(), 1);
        assert_eq!(layout.web_tabs[0].address, "http://localhost:3000");
        assert!(active_web(app).is_some());
    });

    app.update_in(&mut vcx, |app, window, cx| {
        app.set_right_panel_tab(RightPanelTab::Info, window, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, cx| {
        let open_btn = window.find(("panel-port-open", 0usize)).bounds().center();
        window.change_modifiers(Modifiers::shift(), cx);
        window.pointer_move(open_btn, None, cx);
        window.pointer_down(open_btn, MouseButton::Left, cx);
        window.pointer_up(open_btn, MouseButton::Left, cx);
        window.change_modifiers(Modifiers::none(), cx);
    });
    vcx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some("http://localhost:3000"));

    vcx.update(|window, cx| {
        let row = window.find("panel-port-3000-101").bounds().center();
        window.pointer_move(row, None, cx);
        window.pointer_down(row, MouseButton::Right, cx);
        window.pointer_up(row, MouseButton::Right, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, cx| {
        let menu = window.within("popup-menu");
        menu.find_by_label(t(L10nKey::PanelOpenInBrowser));
        menu.find_by_label(t(L10nKey::BrowserOpenExternal));
        let copy = menu.find_by_label(t(L10nKey::CmdCopy)).bounds().center();
        window.pointer_down(copy, MouseButton::Left, cx);
        window.pointer_up(copy, MouseButton::Left, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("localhost:3000".to_string())
    );

    let verifier = RecordingVerifier::new(Ok(55123));
    cx.update(|cx| {
        cx.set_global(BrowserForwardVerifier(verifier.clone()));
    });
    let (remote_app, mut remote_vcx, host, remote_pane, _stream) = remote_terminal_harness(cx);
    remote_vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    let remote_pane_id = remote_pane.read_with(&remote_vcx, |view, _| view.pane_id);
    remote_app.update_in(&mut remote_vcx, |app, window, cx| {
        app.right_panel.procs_pane = Some(remote_pane_id);
        app.right_panel.procs_loading = true;
        app.right_panel.procs = Some(PaneProcs {
            ports: vec![PortEntry {
                port: 8080,
                pid: 202,
                name: "uvicorn".into(),
                addr: "127.0.0.1".into(),
            }],
            ..Default::default()
        });
        app.set_right_panel_tab(RightPanelTab::Info, window, cx);
    });
    settle(&mut remote_vcx);

    remote_vcx.update(|window, cx| {
        let open_btn = window.find(("panel-port-open", 0usize)).bounds().center();
        window.pointer_move(open_btn, None, cx);
        window.pointer_down(open_btn, MouseButton::Left, cx);
        window.pointer_up(open_btn, MouseButton::Left, cx);
    });
    settle(&mut remote_vcx);
    let remote_tab_id = remote_app.read_with(&remote_vcx, |app, _| {
        let layout = app.tool_layout();
        assert_eq!(layout.web_tabs.len(), 1);
        assert_eq!(layout.web_tabs[0].host.as_ref(), Some(&host));
        assert_eq!(layout.web_tabs[0].address, "http://localhost:8080");
        active_web(app).expect("remote port opened in Side Panel Browser")
    });
    assert_eq!(verifier.calls(), [("localhost".to_string(), 8080)]);
    assert_eq!(
        remote_app.read_with(&remote_vcx, |app, _| {
            app.browser_surface_commands(&remote_tab_id)
        }),
        [
            BrowserCommand::SetRouteGuard {
                guard: super::surface::RouteGuard::Origin("http://127.0.0.1:55123".into()),
            },
            BrowserCommand::Navigate {
                url: "http://127.0.0.1:55123".into(),
            },
        ]
    );

    remote_app.update_in(&mut remote_vcx, |app, window, cx| {
        app.set_right_panel_tab(RightPanelTab::Info, window, cx);
    });
    settle(&mut remote_vcx);
    remote_vcx.update(|window, cx| {
        let open_btn = window.find(("panel-port-open", 0usize)).bounds().center();
        window.change_modifiers(Modifiers::shift(), cx);
        window.pointer_move(open_btn, None, cx);
        window.pointer_down(open_btn, MouseButton::Left, cx);
        window.pointer_up(open_btn, MouseButton::Left, cx);
        window.change_modifiers(Modifiers::none(), cx);
    });
    remote_vcx.run_until_parked();
    assert_eq!(
        verifier.calls(),
        [
            ("localhost".to_string(), 8080),
            ("localhost".to_string(), 8080),
        ]
    );
    assert_eq!(cx.opened_url().as_deref(), Some("http://127.0.0.1:55123"));

    remote_vcx.update(|window, cx| {
        let row = window.find("panel-port-8080-202").bounds().center();
        window.pointer_move(row, None, cx);
        window.pointer_down(row, MouseButton::Right, cx);
        window.pointer_up(row, MouseButton::Right, cx);
    });
    settle(&mut remote_vcx);
    remote_vcx.update(|window, cx| {
        let ext = window
            .within("popup-menu")
            .find_by_label(t(L10nKey::BrowserOpenExternal))
            .bounds()
            .center();
        window.pointer_down(ext, MouseButton::Left, cx);
        window.pointer_up(ext, MouseButton::Left, cx);
    });
    remote_vcx.run_until_parked();
    assert_eq!(
        verifier.calls(),
        [
            ("localhost".to_string(), 8080),
            ("localhost".to_string(), 8080),
            ("localhost".to_string(), 8080),
        ]
    );
    assert_eq!(cx.opened_url().as_deref(), Some("http://127.0.0.1:55123"));
}

#[gpui_kit::test]
fn browser_address_bar_supports_editing_selection_and_home_end(cx: &mut TestAppContext) {
    use gpui_kit::test::TestEventExt as _;
    let url = "https://www.baidu.com/s?wd=test&baidutop10&fr=top1000&rsv_idx=2&hisfilter=1";
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    let tab_id = app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page(url, None, cx);
        let tab_id = active_web(app).expect("the page is the front detail");
        app.attach_test_browser_surface(&tab_id, cx);
        tab_id
    });
    settle(&mut vcx);

    // Simulate the page finishing navigation and reporting its URL, as happens on a real webpage.
    app.update_in(&mut vcx, |app, _, cx| {
        app.on_browser_event(
            &tab_id,
            BrowserEvent::Navigated {
                url: url.to_string(),
                can_back: true,
                can_forward: false,
            },
            cx,
        );
    });
    settle(&mut vcx);

    // Focus the address bar by clicking inside it (not programmatic focus).
    vcx.update(|window, cx| {
        let chrome = window.find("browser-chrome").bounds();
        let click_at = gpui_kit::point(chrome.center().x, chrome.center().y);
        window.pointer_move(click_at, None, cx);
        window.pointer_down(click_at, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(click_at, gpui_kit::MouseButton::Left, cx);
    });
    settle(&mut vcx);

    let input = app.read_with(&vcx, |app, _| {
        app.browser_chrome.as_ref().unwrap().input.clone()
    });

    // 0. Mouse drag inside address bar should select a non-empty range.
    vcx.update(|window, cx| {
        let chrome = window.find("browser-chrome").bounds();
        let start = gpui_kit::point(chrome.center().x + gpui_kit::px(40.), chrome.center().y);
        let end = gpui_kit::point(chrome.center().x - gpui_kit::px(40.), chrome.center().y);
        window.pointer_move(start, None, cx);
        window.pointer_down(start, gpui_kit::MouseButton::Left, cx);
        window.pointer_move(end, Some(gpui_kit::MouseButton::Left), cx);
        window.pointer_up(end, gpui_kit::MouseButton::Left, cx);
    });
    settle(&mut vcx);
    assert!(
        !input.read_with(&vcx, |state, _| state.selected_range().is_empty()),
        "mouse drag inside address bar should select text"
    );

    // 1. Home key should move cursor to 0.
    vcx.update(|window, cx| window.press("home", cx));
    settle(&mut vcx);
    assert_eq!(
        input.read_with(&vcx, |state, _| state.cursor()),
        0,
        "Home key should move cursor to start of address bar"
    );

    // 2. End key should move cursor to end.
    vcx.update(|window, cx| window.press("end", cx));
    settle(&mut vcx);
    assert_eq!(
        input.read_with(&vcx, |state, _| state.cursor()),
        url.len(),
        "End key should move cursor to end of address bar"
    );

    // 3. Select all (Ctrl+A / Cmd+A).
    vcx.update(|window, cx| window.press("secondary-a", cx));
    settle(&mut vcx);
    assert_eq!(
        input.read_with(&vcx, |state, _| state.selected_range()),
        0..url.len(),
        "secondary-a should select the entire URL"
    );

    // 4. Editing via backspace / typing.
    vcx.update(|window, cx| {
        window.press("end", cx);
        window.press("backspace", cx);
        window.input("9", cx);
    });
    settle(&mut vcx);
    let expected = format!("{}9", &url[..url.len() - 1]);
    assert_eq!(
        input.read_with(&vcx, |state, _| state.value().to_string()),
        expected,
        "editing the address bar should update its value"
    );
}

#[gpui_kit::test]
fn browser_devtools_zoom_find_and_address_bar_shortcuts(cx: &mut TestAppContext) {
    let url = "https://example.test/docs";
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    let tab_id = app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page(url, None, cx);
        let tab_id = active_web(app).expect("the page is the front detail");
        app.attach_test_browser_surface(&tab_id, cx);
        tab_id
    });
    settle(&mut vcx);

    // focus_browser_address selects the entire URL.
    app.update_in(&mut vcx, |app, window, cx| {
        app.focus_browser_address(window, cx);
    });
    settle(&mut vcx);
    let address_input = app.read_with(&vcx, |app, _| {
        app.browser_chrome.as_ref().unwrap().input.clone()
    });
    assert_eq!(
        address_input.read_with(&vcx, |state, _| state.selected_range()),
        0..url.len(),
        "focus_browser_address must select all text"
    );

    // Editing and pressing Escape reverts the address bar to the current URL.
    app.update_in(&mut vcx, |_, window, cx| {
        address_input.update(cx, |state, cx| {
            state.set_value("unfinished edit", window, cx);
        });
    });
    vcx.update(|window, cx| window.press("escape", cx));
    settle(&mut vcx);
    assert_eq!(
        address_input.read_with(&vcx, |state, _| state.value().to_string()),
        url,
        "Escape in address bar must revert unsaved edits"
    );

    // Submitting a non-URL search phrase falls back to Bing search.
    app.update_in(&mut vcx, |app, window, cx| {
        app.focus_browser_address(window, cx);
        address_input.update(cx, |state, cx| {
            state.set_value("rust gpui", window, cx);
        });
    });
    vcx.update(|window, cx| window.press("enter", cx));
    settle(&mut vcx);
    assert!(
        app.read_with(&vcx, |app, _| app.browser_surface_commands(&tab_id))
            .contains(&BrowserCommand::Navigate {
                url: "https://www.bing.com/search?q=rust+gpui".into(),
            }),
        "non-URL typed input must navigate to Bing search"
    );

    // DevTools and Zoom commands + zoom pill visibility.
    app.update_in(&mut vcx, |app, _, cx| {
        app.browser_open_devtools(&tab_id, cx);
        app.browser_zoom_in(&tab_id, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(
            window.try_find("browser-zoom-reset").is_some(),
            "zoom reset pill must appear when zoom != 100%"
        );
    });
    app.update_in(&mut vcx, |app, _, cx| {
        app.browser_zoom_reset(&tab_id, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(
            window.try_find("browser-zoom-reset").is_none(),
            "zoom reset pill must hide at 100%"
        );
    });
    let commands = app.read_with(&vcx, |app, _| app.browser_surface_commands(&tab_id));
    assert!(commands.contains(&BrowserCommand::OpenDevTools));
    assert!(commands.contains(&BrowserCommand::SetZoom { factor_pct: 110 }));
    assert!(commands.contains(&BrowserCommand::SetZoom { factor_pct: 100 }));

    // Find bar opens, sends Find command, displays match count, and closes cleanly.
    app.update_in(&mut vcx, |app, window, cx| {
        app.browser_find_open(&tab_id, window, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find("browser-find-bar").is_some());
    });
    vcx.update(|window, cx| {
        window.input("hello", cx);
    });
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, _, cx| {
        app.on_browser_event(
            &tab_id,
            BrowserEvent::FindResult {
                active: 2,
                total: 5,
            },
            cx,
        );
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find("browser-find-count").is_some());
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| {
            let find = app.right_panel.web_pages[&tab_id].find.as_ref().unwrap();
            (find.active, find.total)
        }),
        (2, 5)
    );
    app.update_in(&mut vcx, |app, _, cx| {
        app.browser_find_close(&tab_id, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find("browser-find-bar").is_none());
    });
    let commands = app.read_with(&vcx, |app, _| app.browser_surface_commands(&tab_id));
    assert!(commands.contains(&BrowserCommand::Find {
        query: "hello".into(),
        forward: true,
        match_case: false,
    }));
    assert!(commands.contains(&BrowserCommand::StopFind));
}

#[gpui_kit::test]
fn browser_diagnostics_drawer_and_element_picker_feed_into_agent_share(cx: &mut TestAppContext) {
    let scratch = tempfile::tempdir().unwrap();
    let scratch_path = scratch.path().to_string_lossy().into_owned();
    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    settle(&mut vcx);

    let tab_id = app.update_in(&mut vcx, |app, _, cx| {
        app.reveal_agent_preview(
            app.workspace,
            1,
            "http://localhost:5173/app",
            None,
            &scratch_path,
            cx,
        )
        .expect("agent preview opens");
        let tab_id = active_web(app).expect("agent preview is front detail");
        app.attach_test_browser_surface(&tab_id, cx);
        tab_id
    });
    settle(&mut vcx);

    // Diagnostics arrive and populate the drawer.
    app.update_in(&mut vcx, |app, _, cx| {
        app.on_browser_event(
            &tab_id,
            BrowserEvent::Diagnostic(super::surface::PageDiagnosticEvent {
                kind: super::surface::DiagnosticKind::ConsoleError,
                message: "TypeError: boom".into(),
                source: Some("http://localhost:5173/app.tsx:42".into()),
                detail: None,
            }),
            cx,
        );
        app.on_browser_event(
            &tab_id,
            BrowserEvent::Diagnostic(super::surface::PageDiagnosticEvent {
                kind: super::surface::DiagnosticKind::NetworkError,
                message: "HTTP 500 /api/orders".into(),
                source: Some("http://localhost:5173/api/orders".into()),
                detail: None,
            }),
            cx,
        );
        app.browser_toggle_diagnostics_drawer(&tab_id, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find("browser-diagnostics-drawer").is_some());
        assert!(window.try_find("browser-diagnostics-list").is_some());
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.right_panel.web_pages[&tab_id]
            .diagnostics
            .error_count),
        2
    );

    // Element picker toggles on, shows banner, and receives a picked element.
    app.update_in(&mut vcx, |app, _, cx| {
        app.browser_toggle_element_picker(&tab_id, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find("browser-picker-banner").is_some());
    });
    app.update_in(&mut vcx, |app, _, cx| {
        app.on_browser_event(
            &tab_id,
            BrowserEvent::ElementPicked(super::surface::PickedElement {
                tag: "button".into(),
                selector: "button.submit-btn".into(),
                text_preview: "Submit".into(),
                rect: Some(super::surface::ElementRect {
                    x: 12.0,
                    y: 34.0,
                    width: 120.0,
                    height: 36.0,
                }),
                styles: vec![("display".into(), "flex".into())],
                outer_html: "<button class=\"submit-btn\">Submit</button>".into(),
            }),
            cx,
        );
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find("browser-picker-banner").is_none());
        assert!(window.try_find("browser-picked-element-bar").is_some());
    });

    // Open feedback composer, toggle screenshot off, and send element + diagnostics + note directly.
    app.update_in(&mut vcx, |app, window, cx| {
        app.browser_preview_feedback_open(&tab_id, window, cx);
        let feedback_input = app.right_panel.web_pages[&tab_id]
            .feedback
            .as_ref()
            .unwrap()
            .input
            .clone();
        feedback_input.update(cx, |state, cx| {
            state.set_value("Fix button alignment", window, cx);
        });
        app.browser_preview_toggle_attachment(&tab_id, super::FeedbackAttachment::Screenshot, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(
            window
                .try_find("browser-preview-attach-screenshot")
                .is_some()
        );
        assert!(
            window
                .try_find(("browser-preview-attach-element", 0usize))
                .is_some()
        );
        assert!(
            window
                .try_find("browser-preview-attach-diagnostics")
                .is_some()
        );
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.browser_preview_feedback_send(&tab_id, window, cx);
    });
    settle(&mut vcx);

    let inputs = wait_for_inputs(&mut vcx, &mut streams[0], "context share");
    let sent_text = String::from_utf8(inputs.concat()).expect("the prompt is UTF-8");
    assert!(
        sent_text.contains("Fix button alignment"),
        "prompt must contain user feedback: {sent_text}"
    );
    assert!(
        sent_text.contains("button.submit-btn"),
        "prompt must contain picked element selector: {sent_text}"
    );
    assert!(
        sent_text.contains("TypeError: boom") && sent_text.contains("HTTP 500 /api/orders"),
        "prompt must contain page diagnostics: {sent_text}"
    );
    assert!(
        !sent_text.contains("Screenshot (PNG)"),
        "unchecking screenshot must omit PNG attachment: {sent_text}"
    );
}

#[gpui_kit::test]
fn ordinary_page_picker_cancels_on_escape_and_sends_to_context_pane(cx: &mut TestAppContext) {
    use gpui_kit::AssetSource as _;
    assert!(
        crate::ui::assets::Assets
            .load("icons/crosshair.svg")
            .unwrap()
            .is_some(),
        "crosshair icon must be bundled"
    );
    assert!(
        crate::ui::assets::Assets
            .load("icons/bug.svg")
            .unwrap()
            .is_some(),
        "bug icon must be bundled"
    );

    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    crate::daemon::protocol::DaemonMsg::Agent(Some(lyrel_core::core::cli_agent::CLIAgent::OhMyPi))
        .encode(&mut streams[0])
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.update_in(&mut vcx, |app, window, cx| {
        app.browser_running_agent_candidates(window, cx).is_empty()
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "pane 1 must report Claude running"
        );
        settle(&mut vcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let tab_id = app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page("https://example.test/page", None, cx);
        let tab_id = active_web(app).expect("page is front detail");
        app.attach_test_browser_surface(&tab_id, cx);
        tab_id
    });
    settle(&mut vcx);

    // Toggle picker on, then press Escape anywhere in the window -> picker cancels.
    app.update_in(&mut vcx, |app, _, cx| {
        app.browser_toggle_element_picker(&tab_id, cx);
    });
    settle(&mut vcx);
    assert!(app.read_with(&vcx, |app, _| {
        app.right_panel.web_pages[&tab_id].picker_active
    }));
    vcx.update(|window, cx| window.press("escape", cx));
    settle(&mut vcx);
    assert!(
        !app.read_with(&vcx, |app, _| app.right_panel.web_pages[&tab_id]
            .picker_active),
        "Escape must cancel element picker"
    );

    // Pick an element on this ordinary (non-agent-preview) page and send it to the active pane.
    app.update_in(&mut vcx, |app, _, cx| {
        app.on_browser_event(
            &tab_id,
            BrowserEvent::ElementPicked(super::surface::PickedElement {
                tag: "div".into(),
                selector: "#rcnt".into(),
                text_preview: "Search results".into(),
                rect: Some(super::surface::ElementRect {
                    x: 0.0,
                    y: 0.0,
                    width: 2005.0,
                    height: 3023.0,
                }),
                styles: vec![],
                outer_html: "<div id=\"rcnt\"></div>".into(),
            }),
            cx,
        );
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(
            window.try_find("browser-picked-element-send").is_some(),
            "ordinary page must offer Send to active pane button"
        );
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.browser_preview_feedback_open(&tab_id, window, cx);
        app.browser_preview_feedback_send(&tab_id, window, cx);
    });
    settle(&mut vcx);

    let inputs = wait_for_inputs(&mut vcx, &mut streams[0], "ordinary page element share");
    let sent_text = String::from_utf8(inputs.concat()).expect("UTF-8 prompt");
    assert!(sent_text.contains("#rcnt"), "{sent_text}");
}

#[gpui_kit::test]
fn multi_element_picker_and_target_selector_switch_between_panes(cx: &mut TestAppContext) {
    use lyrel_core::core::cli_agent::CLIAgent;

    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    crate::daemon::protocol::DaemonMsg::Agent(Some(CLIAgent::OhMyPi))
        .encode(&mut streams[0])
        .unwrap();
    crate::daemon::protocol::DaemonMsg::Agent(Some(CLIAgent::Pi))
        .encode(&mut streams[1])
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.update_in(&mut vcx, |app, window, cx| {
        app.browser_running_agent_candidates(window, cx).len() < 2
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "both agent panes must report running"
        );
        settle(&mut vcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let tab_id = app.update_in(&mut vcx, |app, _, cx| {
        app.open_web_page("https://example.test/multi", None, cx);
        let tab_id = active_web(app).expect("page is front detail");
        app.attach_test_browser_surface(&tab_id, cx);
        tab_id
    });
    settle(&mut vcx);

    // Pick two distinct elements, plus a duplicate selector that should update in place.
    app.update_in(&mut vcx, |app, _, cx| {
        app.on_browser_event(
            &tab_id,
            BrowserEvent::ElementPicked(super::surface::PickedElement {
                tag: "header".into(),
                selector: "#top-nav".into(),
                text_preview: "Navigation".into(),
                rect: Some(super::surface::ElementRect {
                    x: 0.0,
                    y: 0.0,
                    width: 1200.0,
                    height: 56.0,
                }),
                styles: vec![],
                outer_html: "<header id=\"top-nav\"></header>".into(),
            }),
            cx,
        );
        app.on_browser_event(
            &tab_id,
            BrowserEvent::ElementPicked(super::surface::PickedElement {
                tag: "button".into(),
                selector: "button.cta".into(),
                text_preview: "Buy".into(),
                rect: Some(super::surface::ElementRect {
                    x: 20.0,
                    y: 80.0,
                    width: 100.0,
                    height: 36.0,
                }),
                styles: vec![],
                outer_html: "<button class=\"cta\">Buy</button>".into(),
            }),
            cx,
        );
        app.on_browser_event(
            &tab_id,
            BrowserEvent::ElementPicked(super::surface::PickedElement {
                tag: "button".into(),
                selector: "button.cta".into(),
                text_preview: "Buy Now".into(),
                rect: None,
                styles: vec![],
                outer_html: "<button class=\"cta\">Buy Now</button>".into(),
            }),
            cx,
        );
    });
    settle(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |app, _| app.right_panel.web_pages[&tab_id]
            .picked_elements
            .len()),
        2,
        "duplicate selector updates in place instead of duplicating"
    );

    // Running agent candidates list both agents with clean names, and NewAgent resolves cleanly.
    let second_pane_id = app.update_in(&mut vcx, |app, window, cx| {
        let candidates = app.browser_running_agent_candidates(window, cx);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].label, CLIAgent::OhMyPi.display_name());
        assert_eq!(candidates[1].label, CLIAgent::Pi.display_name());

        let tab = app.web_tab(&tab_id).unwrap();
        app.browser_select_target(
            &tab_id,
            super::BrowserTargetChoice::NewAgent(CLIAgent::Kimi),
            cx,
        );
        assert!(matches!(
            app.resolve_browser_target(&tab, window, cx),
            Some(super::ResolvedBrowserTarget::NewAgent {
                agent: CLIAgent::Kimi,
                ..
            })
        ));

        let second = candidates[1].pane_id;
        app.browser_select_target(&tab_id, super::BrowserTargetChoice::RunningPane(second), cx);
        app.browser_preview_feedback_open(&tab_id, window, cx);
        app.browser_preview_feedback_send(&tab_id, window, cx);
        second
    });
    assert_eq!(second_pane_id, 2);
    settle(&mut vcx);

    let inputs = wait_for_inputs(&mut vcx, &mut streams[1], "switched agent pane share");
    let sent_text = String::from_utf8(inputs.concat()).expect("UTF-8 prompt");
    assert!(sent_text.contains("#top-nav"), "{sent_text}");
    assert!(sent_text.contains("button.cta"), "{sent_text}");
    assert!(sent_text.contains("Buy Now"), "{sent_text}");
}

#[gpui_kit::test]
fn remote_browser_handoff_opens_external_forwards_loopback_and_pre_forwards_oauth_callback(
    cx: &mut TestAppContext,
) {
    let verifier = RecordingVerifier::new(Ok(8400));
    cx.update(|cx| {
        cx.set_global(BrowserForwardVerifier(verifier.clone()));
    });
    let (remote_app, mut remote_vcx, host, _remote_pane, _stream) = remote_terminal_harness(cx);

    // 1. Ordinary external HTTPS URL opens directly in system browser without forwarding.
    remote_app.update_in(&mut remote_vcx, |app, _, cx| {
        app.open_remote_browser_url(host.workspace, 1, "https://example.com/docs", cx)
            .expect("external URL accepted");
    });
    remote_vcx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/docs"));
    assert!(verifier.calls().is_empty());

    // 2. Direct remote localhost URL establishes temporary loopback forward first.
    remote_app.update_in(&mut remote_vcx, |app, _, cx| {
        app.open_remote_browser_url(host.workspace, 1, "http://localhost:3000/app", cx)
            .expect("loopback URL accepted");
    });
    remote_vcx.run_until_parked();
    assert_eq!(verifier.calls(), [("localhost".to_string(), 3000)]);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("http://127.0.0.1:8400/app")
    );

    // 3. Third-party OAuth authorization URL redirecting back to a localhost callback
    // pre-establishes the temporary loopback forward for :8400 before opening,
    // preserving the exact redirect_uri when the same port is bound locally.
    let auth_url = "https://auth.example.com/oauth/authorize?client_id=abc&redirect_uri=http%3A%2F%2Flocalhost%3A8400%2Fcallback&state=xyz";
    remote_app.update_in(&mut remote_vcx, |app, _, cx| {
        app.open_remote_browser_url(host.workspace, 1, auth_url, cx)
            .expect("OAuth authorization URL accepted");
    });
    remote_vcx.run_until_parked();
    assert_eq!(
        verifier.calls(),
        [
            ("localhost".to_string(), 3000),
            ("localhost".to_string(), 8400),
        ]
    );
    assert_eq!(cx.opened_url().as_deref(), Some(auth_url));

    // 4. Non-HTTP(S) schemes are refused.
    remote_app.update_in(&mut remote_vcx, |app, _, cx| {
        assert!(
            app.open_remote_browser_url(host.workspace, 1, "javascript:alert(1)", cx)
                .is_err()
        );
    });
}
