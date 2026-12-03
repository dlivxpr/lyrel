use crate::ui::app::test_window;
use crate::ui::settings::SettingsSection;
use crate::ui::settings::test_window as settings_window;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Focusable as _, TestAppContext};
use lyrel_core::core::config::MotionPreference;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t};

fn set_motion(vcx: &mut gpui_kit::VisualTestContext, preference: MotionPreference) {
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = preference;
        crate::ui::motion::apply(cx);
    });
    vcx.run_until_parked();
}

/// The first `ClientMsg::Input` the pane sent its daemon, if any.
fn pane_input(daemon: &mut crate::daemon::transport::Stream) -> Option<Vec<u8>> {
    use std::io::ErrorKind;
    daemon
        .set_read_timeout(Some(std::time::Duration::from_millis(250)))
        .unwrap();
    loop {
        match crate::daemon::protocol::ClientMsg::read(daemon) {
            Ok(crate::daemon::protocol::ClientMsg::Input(bytes)) => return Some(bytes),
            Ok(_) => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return None;
            }
            Err(e) => panic!("pane socket failed: {e}"),
        }
    }
}

/// Drops the harness pane's SSH link the way the daemon reports it: a failed
/// phase with a reason, then the child exiting. The pane keeps its spec, so
/// the workbench draws the floating notice pill over it.
fn drop_ssh_link(stream: &mut crate::daemon::transport::Stream) {
    use crate::daemon::protocol::{DaemonMsg, SshPhase};
    DaemonMsg::SshStatus {
        phase: SshPhase::Failed {
            reason: "motion-test link drop".into(),
        },
    }
    .encode(stream)
    .unwrap();
    DaemonMsg::Exited { code: None }.encode(stream).unwrap();
}

fn give_pane_an_ssh_spec(
    app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
    vcx: &mut gpui_kit::VisualTestContext,
) {
    use crate::daemon::protocol::NativeSshSpec;
    let mut profile = crate::core::ssh_profile::SshProfile::new("motion-test".to_string());
    profile.host = "motion-test".to_string();
    profile.user = "tester".to_string();
    profile.port = 22;
    let spec: NativeSshSpec = crate::ui::ssh_connect::build_native_ssh_spec(
        &profile,
        &[],
        &crate::core::keychain::InMemoryCredentialStore::new(),
        false,
    );
    app.update_in(vcx, |app, window, cx| {
        let leaf = app.tabs[app.tabs.active_index()]
            .detail_pane(window, cx)
            .expect("the harness has one pane");
        leaf.update(cx, |view, _| {
            view.set_restored_ssh_spec(Some(Box::new(spec)));
        });
    });
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn toast_entrance_settles_and_reduce_keeps_the_pill_static(cx: &mut TestAppContext) {
    let (app, mut vcx, mut stream) = test_window::harness_with_pane(cx);
    give_pane_an_ssh_spec(&app, &mut vcx);

    // Motion allowed: the dropped link raises the pill with a short
    // translation-plus-fade entrance that then settles.
    drop_ssh_link(&mut stream);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        vcx.run_until_parked();
        let up = vcx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find("ssh-strip-reason").is_some()
        });
        if up {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the toast never appeared after the link dropped"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    vcx.update(|window, cx| {
        assert!(
            window.simulate_next_frame(cx) > 0,
            "the toast entrance runs as an animation while motion is allowed"
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        // Deliver callbacks already queued by the entrance, then draw at the
        // settled time and check whether that frame requests another one.
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "the settled toast requests no animation-only frames"
        );
        assert!(
            window.find("ssh-strip-reason").visible(),
            "the settled toast shows its reason at full opacity"
        );
    });

    // Reduce: the same pill stays legible at its final state, statically.
    set_motion(&mut vcx, MotionPreference::Reduce);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        // Drop a callback the preference switch may have queued.
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.find("ssh-strip-reason").visible());
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "a settled toast must not request animation-only frames under Reduce"
        );
    });
}

#[gpui_kit::test]
fn connection_notice_exit_fades_downward_retriggers_mid_exit_and_honors_reduce(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, mut streams) = test_window::harness_with_tabs(cx, 2);
    set_motion(&mut vcx, MotionPreference::Allow);
    // Switch to tab 0, give it an SSH spec, and drop its link so the notice appears.
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(0, window, cx);
    });
    vcx.run_until_parked();
    give_pane_an_ssh_spec(&app, &mut vcx);
    drop_ssh_link(&mut streams[0]);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        vcx.run_until_parked();
        let up = vcx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find("ssh-strip-reason").is_some()
        });
        if up {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the SSH notice never appeared after the link dropped"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.find("ssh-strip-reason").visible());
    });

    // Resolving/dismissing the notice (switching to connected tab 1) plays a
    // 150ms downward fade-out without blocking keyboard input to tab 1.
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(1, window, cx);
    });
    vcx.run_until_parked();
    let exit_y_start = vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("ssh-strip-reason").is_none(),
            "live notice pill should be gone once resolved"
        );
        let exiting = window.find("ssh-status-strip-exiting");
        assert!(exiting.visible(), "exiting notice should be mounted");
        assert!(
            window.simulate_next_frame(cx) > 0,
            "notice exit should animate under Normal motion"
        );
        exiting.bounds().origin.y
    });

    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(60));
    vcx.run_until_parked();
    let exit_y_mid = vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        window.find("ssh-status-strip-exiting").bounds().origin.y
    });
    assert!(
        exit_y_mid > exit_y_start,
        "exiting notice must move downward (+FLOAT_OFFSET): start={exit_y_start:?}, mid={exit_y_mid:?}"
    );

    // Keystrokes pass straight through while the notice is exiting.
    vcx.simulate_keystrokes("x");
    vcx.run_until_parked();
    assert_eq!(
        pane_input(&mut streams[1]).as_deref(),
        Some(&b"x"[..]),
        "exiting notice must not block keyboard input to the live terminal"
    );

    // After NOTICE_EXIT_MS (150ms), the exiting notice unmounts with 0 trailing frames.
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(120));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("ssh-status-strip-exiting").is_none(),
            "exiting notice must unmount after NOTICE_EXIT_MS"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "unmounted notice must request 0 trailing frames"
        );
    });

    // Mid-exit re-trigger: return to tab 0, settle, leave to start exit, then
    // return to tab 0 mid-exit — exiting pill clears and live pill re-enters cleanly.
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(0, window, cx);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.find("ssh-strip-reason").visible());
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(1, window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("ssh-status-strip-exiting").is_some());
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(50));
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(0, window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("ssh-status-strip-exiting").is_none(),
            "mid-exit re-trigger must cancel the exiting pill immediately"
        );
        assert!(
            window.try_find("ssh-strip-reason").is_some(),
            "mid-exit re-trigger must mount the live pill immediately"
        );
    });

    // Snappy (0.5x = 75ms) unmounts before Normal's 150ms base duration.
    set_motion(&mut vcx, MotionPreference::Snappy);
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(1, window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("ssh-status-strip-exiting").is_some());
        assert!(window.simulate_next_frame(cx) > 0);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(90));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("ssh-status-strip-exiting").is_none(),
            "Snappy notice exit (75ms) must unmount by 90ms"
        );
        assert_eq!(window.simulate_next_frame(cx), 0);
    });

    // Reduce / Off unmounts in 0 frames.
    set_motion(&mut vcx, MotionPreference::Reduce);
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(0, window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.find("ssh-strip-reason").visible());
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(1, window, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("ssh-status-strip-exiting").is_none(),
            "Reduce must not mount an exiting notice pill"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Reduce notice dismissal must complete in 0 animation frames"
        );
    });
}

#[gpui_kit::test]
fn pending_pane_handoff_focuses_immediately_passes_keystrokes_mid_fade_and_honors_reduce(
    cx: &mut TestAppContext,
) {
    use crate::ui::pane::PaneSlot;
    use lyrel_ui_base::actions::SplitRight;

    let (app, mut vcx, _stream) = test_window::harness_with_pane(cx);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Helper: split right to create a focused PendingPane, then deliver a test shell.
    let spawn_and_land = |app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
                          vcx: &mut gpui_kit::VisualTestContext,
                          pane_id: u64| {
        app.update_in(vcx, |app, window, cx| {
            app.focus_active(window, cx);
        });
        vcx.dispatch_action(SplitRight);
        vcx.run_until_parked();

        let (pending, daemon) = app.update_in(vcx, |app, window, cx| {
            let pending = app.tabs[app.tabs.active_index()]
                .pane
                .leaves()
                .into_iter()
                .find_map(|slot| match slot {
                    PaneSlot::Connecting(p) => Some(p),
                    PaneSlot::Ready(_) => None,
                })
                .expect("SplitRight must create a PendingPane");
            window.focus(&pending.read(cx).focus_handle(cx), cx);
            let (parts, daemon) =
                lyrel_terminal::view::quiet_test_shell_parts(pane_id, Some(app.workspace));
            pending.update(cx, |p, cx| p.deliver_test_shell(parts, window, cx));
            (pending, daemon)
        });
        let _ = pending;
        vcx.run_until_parked();

        let ready = app.update_in(vcx, |app, _, cx| {
            app.tabs[app.tabs.active_index()]
                .pane
                .terminals()
                .into_iter()
                .find(|t| t.read(cx).pane_id == pane_id)
                .expect("land_pane must mount the live TerminalView immediately")
        });
        (ready, daemon)
    };

    // Normal motion (160ms): live terminal mounts & focuses on frame 1 while the
    // non-intercepting loading overlay fades out over PENDING_FADE_MS.
    let (ready_1, mut daemon_1) = spawn_and_land(&app, &mut vcx, 42);
    let overlay_1 = (
        "pending-pane-handoff",
        ready_1.entity_id().as_u64() as usize,
    );
    let focus_1 = ready_1.read_with(&vcx, |v, cx| v.focus_handle(cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.focused(cx),
            Some(focus_1.clone()),
            "live terminal must be focused immediately on frame 1"
        );
        assert!(
            window.find(overlay_1).visible(),
            "fading loading overlay must be mounted on frame 1 under Normal motion"
        );
        assert!(
            window.simulate_next_frame(cx) > 0,
            "pending handoff fade must animate under Normal motion"
        );
    });

    // Mid-fade (60ms < 160ms): overlay is still fading, yet keystrokes pass
    // straight through to ClientMsg::Input immediately.
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(60));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find(overlay_1).is_some(),
            "loading overlay should still be fading at 60ms"
        );
    });
    vcx.simulate_keystrokes("z");
    vcx.run_until_parked();
    assert_eq!(
        pane_input(&mut daemon_1).as_deref(),
        Some(&b"z"[..]),
        "keystrokes typed mid-fade must reach the daemon PTY stream immediately"
    );

    // Settled (> 160ms): overlay unmounts cleanly with 0 trailing frames.
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(140));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find(overlay_1).is_none(),
            "loading overlay must unmount after PENDING_FADE_MS"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "unmounted loading overlay must request 0 trailing frames"
        );
    });

    // Snappy (0.5x = 80ms) settles before Normal's 160ms base duration.
    set_motion(&mut vcx, MotionPreference::Snappy);
    let (ready_2, _daemon_2) = spawn_and_land(&app, &mut vcx, 43);
    let overlay_2 = (
        "pending-pane-handoff",
        ready_2.entity_id().as_u64() as usize,
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find(overlay_2).visible());
        assert!(window.simulate_next_frame(cx) > 0);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(95));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find(overlay_2).is_none(),
            "Snappy handoff (80ms) must unmount by 95ms"
        );
        assert_eq!(window.simulate_next_frame(cx), 0);
    });

    // Reduce / Off: live terminal focuses immediately, no overlay is mounted, 0 frames.
    set_motion(&mut vcx, MotionPreference::Reduce);
    let (ready_3, mut daemon_3) = spawn_and_land(&app, &mut vcx, 44);
    let overlay_3 = (
        "pending-pane-handoff",
        ready_3.entity_id().as_u64() as usize,
    );
    let focus_3 = ready_3.read_with(&vcx, |v, cx| v.focus_handle(cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        // Drain any one-shot mount/preference callback without advancing the clock.
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(window.focused(cx), Some(focus_3));
        assert!(
            window.try_find(overlay_3).is_none(),
            "Reduce must not mount a fading handoff overlay"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Reduce pending handoff must complete in 0 animation frames"
        );
    });
    vcx.simulate_keystrokes("k");
    vcx.run_until_parked();
    assert_eq!(
        pane_input(&mut daemon_3).as_deref(),
        Some(&b"k"[..]),
        "keystrokes reach the live terminal immediately under Reduce"
    );
}

#[gpui_kit::test]
fn picker_entrance_settles_and_fast_dismiss_returns_the_keyboard(cx: &mut TestAppContext) {
    let (app, mut vcx, mut streams) = test_window::harness_with_tabs(cx, 1);
    let daemon = &mut streams[0];
    let chord = vcx
        .update(|_, cx| crate::ui::keymap::effective_key("TogglePalette", cx))
        .unwrap_or_else(|| panic!("TogglePalette is bound"));
    let pane_focus = app.update_in(&mut vcx, |app, window, cx| {
        app.focus_active(window, cx);
        app.tabs[app.tabs.active_index()]
            .detail_pane(window, cx)
            .expect("the harness has one pane")
            .read(cx)
            .focus_handle(cx)
    });
    let showing = |vcx: &mut gpui_kit::VisualTestContext| {
        app.read_with(vcx, |app, cx| app.search.view().map(|s| s.read(cx).tab()))
    };

    vcx.simulate_keystrokes(&chord);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("search-card");
        assert!(
            window.simulate_next_frame(cx) > 0,
            "the picker's entrance runs as an animation while motion is allowed"
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "the settled picker requests no animation-only frames"
        );
        assert!(
            window.find("search-card").visible(),
            "the picker is fully shown once the entrance settles"
        );
        assert_ne!(
            window.focused(cx),
            Some(pane_focus.clone()),
            "opening the picker moves the keyboard to its query field"
        );
    });

    // A fast dismissal does not wait for anything: the card is gone, the
    // keyboard is back on the pane, and the next keystroke reaches it.
    vcx.simulate_keystrokes(&chord);
    vcx.simulate_keystrokes(&chord);
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(5));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let edge = gpui_kit::point(gpui_kit::px(24.), gpui_kit::px(2.));
        window.click_at("search-card", edge, cx);
        assert!(
            window.try_find("search-card").is_some(),
            "a press inside the moving card must not dismiss it"
        );
    });
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("search-card").is_none(),
            "the dismissed picker is gone immediately"
        );
        assert_eq!(
            window.focused(cx),
            Some(pane_focus.clone()),
            "dismissing the picker returns the keyboard to the pane"
        );
    });
    assert_eq!(showing(&mut vcx), None, "the palette reports closed");
    vcx.simulate_keystrokes("q");
    vcx.run_until_parked();
    assert_eq!(
        pane_input(daemon).as_deref(),
        Some(&b"q"[..]),
        "after a fast dismissal the keyboard reaches the pane without waiting for a transition"
    );

    // Reduce: the reopened picker is fully usable at its final state, with no
    // animation frames at all.
    set_motion(&mut vcx, MotionPreference::Reduce);
    vcx.simulate_keystrokes(&chord);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        window.find("search-card");
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Reduce opens the picker at its final state without animation frames"
        );
    });
}

/// The hint reveal uses a real-time `smol::Timer`, as in the `ui::hints` tests.
fn sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

#[gpui_kit::test]
fn held_hint_badges_fade_in_and_out_without_idle_frames(cx: &mut TestAppContext) {
    let (_app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    set_motion(&mut vcx, MotionPreference::Allow);
    // Finish the seeded row's own entrance first. Its clipped wrapper is
    // temporary and would otherwise remount the badge when the row settles.
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.render_frame(cx));
    let hold = vcx
        .update(|_, cx| crate::ui::keymap::tab_badge_hold(cx))
        .expect("the shipped tab chords are on a modifier");

    // Hold: after the real reveal delay the badges fade in, then settle.
    vcx.simulate_modifiers_change(hold);
    sleep_ms(300);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("tab-badge", 0usize));
        assert!(
            window.simulate_next_frame(cx) > 0,
            "the badge fade-in runs as an animation while motion is allowed"
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(600));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.find(("tab-badge", 0usize)).visible(),
            "the held badges stay shown at their final state"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "held badges settle and request no idle frames"
        );
    });

    // Release: the badges dismiss instantly as state and fade out visually,
    // then unmount — the final state never waits on the transition.
    vcx.simulate_modifiers_change(gpui_kit::Modifiers::none());
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find_all(("tab-badge", 0usize)).len(),
            1,
            "the badges stay mounted while they fade out"
        );
    });
    // A second, unrelated modifier event during the fade must not cancel
    // unmounting. It only cancels a pending hold-to-reveal timer.
    vcx.simulate_modifiers_change(gpui_kit::Modifiers::shift());
    vcx.run_until_parked();
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.find_all(("tab-badge", 0usize)).is_empty(),
            "the badges unmount once the fade-out completes"
        );
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(window.simulate_next_frame(cx), 0);
    });

    // Changing to Reduce consumes the running fade, so returning to Allow
    // before its old deadline must not bring the badge slot back.
    vcx.simulate_modifiers_change(hold);
    sleep_ms(300);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("tab-badge", 0usize));
    });
    vcx.simulate_modifiers_change(gpui_kit::Modifiers::none());
    set_motion(&mut vcx, MotionPreference::Reduce);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("tab-badge", 0usize)).is_none());
    });
    set_motion(&mut vcx, MotionPreference::Allow);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("tab-badge", 0usize)).is_none(),
            "Allow does not replay a fade cancelled by Reduce"
        );
    });
}

#[gpui_kit::test]
fn reduced_held_hints_appear_static_and_a_fast_tap_raises_nothing(cx: &mut TestAppContext) {
    let (_app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    let hold = vcx
        .update(|_, cx| crate::ui::keymap::tab_badge_hold(cx))
        .expect("the shipped tab chords are on a modifier");
    set_motion(&mut vcx, MotionPreference::Reduce);

    // A tap shorter than the hold delay raises no badges at all.
    vcx.simulate_modifiers_change(hold);
    sleep_ms(120);
    vcx.simulate_modifiers_change(gpui_kit::Modifiers::none());
    sleep_ms(400);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.find_all(("tab-badge", 0usize)).is_empty(),
            "a tap shorter than the hold delay raises no badges"
        );
    });

    // A real hold under Reduce shows the final state with no animation frames.
    vcx.simulate_modifiers_change(hold);
    sleep_ms(300);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        window.find(("tab-badge", 0usize));
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Reduce shows held hints at their final state without animation frames"
        );
    });

    // Releasing under Reduce dismisses them; nothing keeps requesting frames.
    vcx.simulate_modifiers_change(gpui_kit::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find_all(("tab-badge", 0usize)).is_empty());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
}

fn choose_motion(vcx: &mut gpui_kit::VisualTestContext, index: usize) {
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("motion-preference-trigger", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click(format!("motion-preference-item-{index}"), cx);
    });
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn motion_preference_round_trips_through_settings_and_reload(cx: &mut TestAppContext) {
    // Every test in this process writes to the same scratch config.json; keep
    // a save→load→assert sequence atomic against a concurrent writer.
    let _config_file = Config::lock_config_file();
    let (settings, mut vcx) = settings_window::harness(cx);
    let dir =
        lyrel_core::core::config::config_dir_path().expect("the harness pins a scratch config");
    settings.update_in(&mut vcx, |settings, window, cx| {
        cx.global_mut::<Config>().font_size = 17.0;
        settings.navigate_settings(
            SettingsSection::Appearance,
            Some(L10nKey::SettingsMotionPreference),
            window,
            cx,
        );
        let search = settings
            .active_settings()
            .unwrap()
            .navigation
            .search()
            .clone();
        search.update(cx, |search, cx| search.set_value("motion", window, cx));
        settings.autoselect_settings_search(cx);
    });
    vcx.run_until_parked();

    choose_motion(&mut vcx, 1);
    vcx.update(|_, cx| {
        assert_eq!(
            cx.global::<Config>().motion_preference,
            MotionPreference::Reduce
        );
        assert!(cx.reduce_motion(), "Reduce reaches the framework flag");
    });
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["motion_preference"], "reduce");
    assert_eq!(
        saved["font_size"], 17.0,
        "an unrelated preference survives the write"
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("motion-preference-trigger").label(),
            Some(t(L10nKey::SettingsMotionReduce))
        );
    });

    choose_motion(&mut vcx, 2);
    vcx.update(|window, cx| {
        assert_eq!(
            cx.global::<Config>().motion_preference,
            MotionPreference::Snappy
        );
        assert!(!cx.reduce_motion(), "Snappy releases reduced motion");
        assert_eq!(crate::ui::motion::speed_scale(cx), 0.5);
        window.render_frame(cx);
        assert_eq!(
            window.find("motion-preference-trigger").label(),
            Some(t(L10nKey::SettingsMotionSnappy))
        );
    });
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["motion_preference"], "snappy");

    choose_motion(&mut vcx, 3);
    vcx.update(|window, cx| {
        assert_eq!(
            cx.global::<Config>().motion_preference,
            MotionPreference::Fast
        );
        assert!(!cx.reduce_motion(), "Fast releases reduced motion");
        assert_eq!(crate::ui::motion::speed_scale(cx), 0.75);
        window.render_frame(cx);
        assert_eq!(
            window.find("motion-preference-trigger").label(),
            Some(t(L10nKey::SettingsMotionFast))
        );
    });
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["motion_preference"], "fast");

    choose_motion(&mut vcx, 4);
    vcx.update(|window, cx| {
        assert_eq!(
            cx.global::<Config>().motion_preference,
            MotionPreference::Allow
        );
        assert!(!cx.reduce_motion(), "Allow releases reduced motion");
        assert_eq!(crate::ui::motion::speed_scale(cx), 1.0);
        window.render_frame(cx);
        assert_eq!(
            window.find("motion-preference-trigger").label(),
            Some(t(L10nKey::SettingsMotionAllow))
        );
    });
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["motion_preference"], "allow");

    // Save Reduce, then let a different in-memory state stand in for the next
    // launch: reloading the file is the same path a hand edit and a restart
    // take, and it must restore both the policy and unrelated settings.
    choose_motion(&mut vcx, 1);
    vcx.update(|_, cx| {
        let mut cfg = cx.global::<Config>().clone();
        cfg.motion_preference = MotionPreference::Allow;
        cx.set_global(cfg);
        crate::ui::motion::apply(cx);
        assert!(!cx.reduce_motion());
    });
    vcx.update(|_, cx| {
        let mut announced = false;
        crate::apply_reloaded_config(
            cx,
            lyrel_ui_base::config::Config::load_with_outcome(),
            &mut announced,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert_eq!(
            cx.global::<Config>().motion_preference,
            MotionPreference::Reduce
        );
        assert!(cx.reduce_motion(), "reload restores the saved policy");
        assert_eq!(cx.global::<Config>().font_size, 17.0);
        window.render_frame(cx);
        assert_eq!(
            window.find("motion-preference-trigger").label(),
            Some(t(L10nKey::SettingsMotionReduce))
        );
    });

    choose_motion(&mut vcx, 0);
    vcx.update(|_, cx| {
        assert_eq!(
            cx.global::<Config>().motion_preference,
            MotionPreference::System
        );
    });
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["motion_preference"], "system");
}

#[gpui_kit::test]
fn window_activation_keeps_an_explicit_override(cx: &mut TestAppContext) {
    let (settings, mut vcx) = settings_window::harness(cx);
    settings.update_in(&mut vcx, |settings, _, cx| {
        settings.set_motion_preference(MotionPreference::Reduce, cx);
    });
    vcx.update(|_, cx| assert!(cx.reduce_motion()));

    vcx.deactivate_window();
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        assert!(
            cx.reduce_motion(),
            "reactivation must not erase an explicit Reduce"
        );
    });

    for pref in [
        MotionPreference::Snappy,
        MotionPreference::Fast,
        MotionPreference::Allow,
    ] {
        settings.update_in(&mut vcx, |settings, _, cx| {
            settings.set_motion_preference(pref, cx);
        });
        vcx.deactivate_window();
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            assert_eq!(cx.global::<Config>().motion_preference, pref);
            assert!(
                !cx.reduce_motion(),
                "reactivation must not erase an explicit {pref:?}"
            );
        });
    }

    settings.update_in(&mut vcx, |settings, _, cx| {
        settings.set_motion_preference(MotionPreference::System, cx);
    });
    vcx.deactivate_window();
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        assert_eq!(
            cx.global::<Config>().motion_preference,
            MotionPreference::System
        );
        // Under the test scheduler the platform is never consulted, so the
        // last value is retained by design. A real Windows/macOS activation
        // re-reads the OS through `apply_system_reduce_motion`.
    });
}

#[gpui_kit::test]
fn one_policy_settles_every_open_workbench_window(cx: &mut TestAppContext) {
    let (_, mut first) = test_window::harness(cx);
    let (_, mut second) = test_window::harness(cx);
    first.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = MotionPreference::Reduce;
        crate::ui::motion::apply(cx);
    });
    for window in [&mut first, &mut second] {
        window.run_until_parked();
        window.update(|window, cx| {
            assert!(cx.reduce_motion());
            window.render_frame(cx);
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert!(window.find("home-page").visible());
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "every open window sees the same settled policy"
            );
        });
    }
}

#[gpui_kit::test]
fn reduced_home_is_visible_and_settles_without_animation_frames(cx: &mut TestAppContext) {
    let (_, mut vcx) = test_window::harness(cx);
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = MotionPreference::Reduce;
        crate::ui::motion::apply(cx);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        // Drop a callback the initial default-policy frame may have queued
        // before the reduction took effect.
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.find("home-page").visible());
        assert!(cx.reduce_motion());
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "a settled home page must not request animation-only frames"
        );
    });
}

#[gpui_kit::test]
fn reduced_terminal_input_still_reaches_the_real_pane(cx: &mut TestAppContext) {
    use crate::daemon::protocol::ClientMsg;
    use std::io::ErrorKind;
    use std::time::Duration;

    let (app, mut vcx, mut stream) = test_window::harness_with_pane(cx);
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = MotionPreference::Reduce;
        crate::ui::motion::apply(cx);
        assert!(cx.reduce_motion());
    });
    app.update_in(&mut vcx, |app, window, cx| app.focus_active(window, cx));
    vcx.run_until_parked();
    vcx.simulate_keystrokes("ctrl-u");
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    loop {
        match ClientMsg::read(&mut stream) {
            Ok(ClientMsg::Input(bytes)) => {
                assert_eq!(bytes, b"\x15");
                break;
            }
            Ok(_) => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                panic!("terminal input never reached the pane under reduced motion");
            }
            Err(error) => panic!("pane socket failed: {error}"),
        }
    }
}

#[gpui_kit::test]
fn speed_tiers_scale_panel_slide_progress_and_preserve_critical_spring_damping(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);

    // Verify critically damped spring scaling preserves zeta = 1 across tiers.
    for (pref, expected_scale) in [
        (MotionPreference::Snappy, 0.5f32),
        (MotionPreference::Fast, 0.75f32),
        (MotionPreference::Allow, 1.0f32),
    ] {
        set_motion(&mut vcx, pref);
        vcx.update(|_, cx| {
            assert_eq!(crate::ui::motion::speed_scale(cx), expected_scale);
            let scaled = crate::ui::motion::spring(crate::ui::motion::HINT_FADE, cx);
            let zeta = scaled.damping / (2.0 * (scaled.stiffness * scaled.mass).sqrt());
            assert!(
                (zeta - 1.0).abs() < 1e-4,
                "spring damping ratio must stay critically damped for {pref:?}, got {zeta}"
            );
            assert!(
                (scaled.stiffness
                    - crate::ui::motion::HINT_FADE.stiffness / (expected_scale * expected_scale))
                    .abs()
                    < 1e-2
            );
            assert!(
                (scaled.damping - crate::ui::motion::HINT_FADE.damping / expected_scale).abs()
                    < 1e-2
            );
        });
    }

    // Measure intermediate left-sidebar open slide width at the exact same
    // elapsed time (65ms) across Snappy (130ms), Fast (195ms), and Allow (260ms).
    let sample_slide_width =
        |vcx: &mut gpui_kit::VisualTestContext, pref: MotionPreference| -> f32 {
            // Start from a settled closed sidebar.
            set_motion(vcx, MotionPreference::Reduce);
            app.update_in(vcx, |app, _window, cx| {
                if app.sidebar_open(cx) {
                    app.toggle_left_panel(cx);
                }
            });
            vcx.run_until_parked();
            vcx.update(|window, cx| window.render_frame(cx));

            // Switch to target speed tier and open the sidebar.
            set_motion(vcx, pref);
            app.update_in(vcx, |app, _window, cx| {
                app.toggle_left_panel(cx);
            });
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.render_frame(cx);
                let _ = window.simulate_next_frame(cx);
            });
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(65));
            vcx.run_until_parked();
            let mid_width = vcx.update(|window, cx| {
                window.render_frame(cx);
                f32::from(window.find("left-panel-slide").bounds().size.width)
            });
            // Settle cleanly before next tier.
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(400));
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            });
            mid_width
        };

    let snappy_w = sample_slide_width(&mut vcx, MotionPreference::Snappy);
    let fast_w = sample_slide_width(&mut vcx, MotionPreference::Fast);
    let allow_w = sample_slide_width(&mut vcx, MotionPreference::Allow);

    assert!(
        allow_w > 0.0 && snappy_w > fast_w && fast_w > allow_w,
        "expected Snappy ({snappy_w}) > Fast ({fast_w}) > Allow ({allow_w}) > 0 at 65ms"
    );
}

#[gpui_kit::test]
fn reduced_motion_keeps_working_waiting_dots_static_and_parked_deck_zero_frame(
    cx: &mut TestAppContext,
) {
    use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
    use crate::daemon::protocol::DaemonMsg;

    let (app, mut vcx, mut streams) = test_window::harness_with_tabs(cx, 1);
    let daemon = &mut streams[0];
    set_motion(&mut vcx, MotionPreference::Reduce);

    DaemonMsg::Agent(Some(CLIAgent::OhMyPi))
        .encode(daemon)
        .unwrap();

    // Working and Waiting coding-agent dots must not blink or schedule frames under Off.
    for status in [AgentStatus::Working, AgentStatus::Waiting] {
        app.update_in(&mut vcx, |_app, _window, cx| {
            cx.global_mut::<Config>().animate_blocked_tabs = true;
        });
        let state = AgentSessionState {
            status,
            message: None,
            session_id: Some("motion-test-sid".into()),
            launch_argv: Some(vec!["omp".into()]),
            rich: true,
            cwd: None,
            activity: 0,
            turns: 0,
            pending_requests: Vec::new(),
            request_resume_status: Default::default(),
            pending_stop: false,
            readout: Default::default(),
            since_ms: None,
        };
        DaemonMsg::AgentStatus(Some(Box::new(state)))
            .encode(daemon)
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            app.update_in(&mut vcx, |app, window, cx| {
                if let Some(leaf) = app.tabs[app.tabs.active_index()].detail_pane(window, cx) {
                    leaf.update(cx, |view, cx| {
                        view.poll_agent_status(false, window, cx);
                    });
                }
            });
            vcx.run_until_parked();
            let observed = app.read_with(&vcx, |app, cx| {
                app.tabs[app.tabs.active_index()].agent_indicator_status(cx)
            });
            if observed == Some(status) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pane never observed {status:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(1200));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "{status:?} status dot must schedule 0 frames under Reduce"
            );
        });
        app.read_with(&vcx, |app, _| {
            assert!(
                app.working_dot_on,
                "{status:?} status dot must stay statically lit under Reduce"
            );
        });
    }

    // Parked pane deck fan opens immediately with 0 animation frames under Off.
    app.update_in(&mut vcx, |app, window, cx| {
        let deck = app.parked_deck.clone();
        deck.update(cx, |deck, cx| {
            deck.sync_cards(
                vec![crate::ui::parked_deck::ParkedCard::new(
                    42, "shell", "~", true,
                )],
                window,
                cx,
            );
            deck.show_for_pointer(cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "parked pane deck must settle with 0 animation frames under Reduce"
        );
    });
}
