//! Whole-window GPUI tests for the per-status notification settings matrix,
//! sound volume slider, 6-grid in-app notification positioner, and blocked-tab
//! animation toggle (#557).

use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
use crate::daemon::protocol::DaemonMsg;
use crate::ui::app::LyrelApp;
use crate::ui::app::test_window::harness_with_tabs;
use crate::ui::program_attention::TerminalViewProgramSource as _;
use crate::ui::settings::{ActivityChannel, SettingsSection};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Bounds, Context, IntoElement, Render, TestAppContext, VisualTestContext, Window, div,
    prelude::*, px,
};
use lyrel_core::core::config::{
    ActivityState, Config as CoreConfig, MotionPreference, NotificationPosition, NotifyMode,
};
use lyrel_core::core::program_status::{
    ProgramDelta, ProgramRecord, ProgramSnapshot, ProgramState, ProgramStatusFrame,
};
use crate::legacy_terminal::desktop_notification::{
    capture_test_notifications, capture_test_sounds, take_test_notifications,
    take_test_sound_volumes,
};
use lyrel_ui_base::config::{Config, pin_test_config_dir};
use lyrel_ui_base::i18n::L10nKey;
use std::time::{Duration, Instant};

#[gpui_kit::test]
fn per_status_four_channel_matrix_persists_across_restarts(cx: &mut TestAppContext) {
    let _lock = Config::lock_config_file();
    pin_test_config_dir();
    let (settings, _creds, mut vcx) = crate::ui::settings::test_window::harness_standalone(cx);

    // Every status row (Running/Working, Waiting/Blocked, Ended/Done, Failed/Error)
    // must support all four channels independently and persist immediately.
    settings.update(&mut vcx, |settings, cx| {
        settings.set_activity_channel(ActivityState::Running, ActivityChannel::Tab, false, cx);
        settings.set_activity_channel(ActivityState::Running, ActivityChannel::Desktop, true, cx);
        settings.set_activity_channel(ActivityState::Running, ActivityChannel::Sound, true, cx);
        settings.set_activity_channel(ActivityState::Running, ActivityChannel::Badge, true, cx);

        settings.set_activity_channel(ActivityState::Waiting, ActivityChannel::Sound, true, cx);
        settings.set_activity_channel(ActivityState::Ended, ActivityChannel::Badge, true, cx);
        settings.set_activity_channel(ActivityState::Failed, ActivityChannel::Desktop, false, cx);
    });
    vcx.run_until_parked();

    vcx.update(|_, cx| {
        let activity = cx.global::<Config>().program_activity;
        assert!(!activity.running.tab);
        assert!(activity.running.desktop);
        assert!(activity.running.sound);
        assert!(activity.running.badge);
        assert!(activity.waiting.sound);
        assert!(activity.ended.badge);
        assert!(!activity.failed.desktop);
    });

    // Reload from disk to confirm persistence across restarts.
    let reloaded = CoreConfig::load();
    assert!(!reloaded.program_activity.running.tab);
    assert!(reloaded.program_activity.running.desktop);
    assert!(reloaded.program_activity.running.sound);
    assert!(reloaded.program_activity.running.badge);
    assert!(reloaded.program_activity.waiting.sound);
    assert!(reloaded.program_activity.ended.badge);
    assert!(!reloaded.program_activity.failed.desktop);

    // Resetting the Running row restores all four Running channels to defaults.
    settings.update_in(&mut vcx, |settings, window, cx| {
        settings.reset_settings_value(L10nKey::ActivityRowRunning, window, cx);
    });
    vcx.run_until_parked();
    let after_reset = CoreConfig::load();
    assert!(after_reset.program_activity.running.tab);
    assert!(!after_reset.program_activity.running.desktop);
    assert!(!after_reset.program_activity.running.sound);
    assert!(!after_reset.program_activity.running.badge);
}

#[gpui_kit::test]
fn working_desktop_and_sound_channels_and_volume_take_effect_immediately(cx: &mut TestAppContext) {
    let _lock = Config::lock_config_file();
    pin_test_config_dir();
    let _notes = capture_test_notifications();
    let _sounds = capture_test_sounds();

    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().notify_on_command_finish = NotifyMode::Always;
    });
    let view = app.update(&mut vcx, |app, _| app.tabs[0].pane.terminals()[0].clone());
    let source = view.read_with(&*vcx, |view, _| view.program_source());

    // Baseline establishes session without notifying.
    let idle = ProgramRecord::new(
        "build".into(),
        ProgramState::Idle,
        None,
        Some("cargo".into()),
        None,
        None,
        None,
        1,
        1,
        0,
    );
    app.update_in(&mut vcx, |app, window, cx| {
        app.observe_program_attention(
            &view,
            &[ProgramStatusFrame::Baseline(ProgramSnapshot::new(
                "session-working".into(),
                1,
                0,
                vec![idle],
            ))],
            window,
            cx,
        );
    });
    let _ = take_test_notifications();
    let _ = take_test_sound_volumes();

    // Open Settings, enable Running desktop + sound, and set volume to 0.45.
    let settings = crate::ui::settings::test_window::open(&app, &mut vcx);
    settings.update(&mut vcx, |settings, cx| {
        settings.set_activity_channel(ActivityState::Running, ActivityChannel::Desktop, true, cx);
        settings.set_activity_channel(ActivityState::Running, ActivityChannel::Sound, true, cx);
        settings.set_notification_volume(0.45, cx);
    });
    vcx.run_until_parked();

    assert_eq!(CoreConfig::load().notification_volume, 0.45);

    // Transitioning a program record into Working immediately delivers both
    // desktop notification and volume-scaled sound.
    let working_1 = ProgramRecord::new(
        "build".into(),
        ProgramState::Working,
        None,
        Some("cargo".into()),
        Some("Compiling".into()),
        None,
        None,
        2,
        2,
        0,
    );
    app.update_in(&mut vcx, |app, window, cx| {
        app.observe_program_attention(
            &view,
            &[ProgramStatusFrame::Update(ProgramDelta::new(
                "session-working".into(),
                2,
                0,
                vec![working_1],
                Vec::new(),
            ))],
            window,
            cx,
        );
    });
    let notes = take_test_notifications();
    let sounds = take_test_sound_volumes();
    assert_eq!(notes.len(), 1, "Working desktop channel should deliver");
    assert_eq!(
        sounds,
        vec![0.45],
        "Working sound channel should play at configured volume"
    );

    // Muting via volume = 0.0 silences sound while desktop delivery stays active.
    settings.update(&mut vcx, |settings, cx| {
        settings.set_notification_volume(0.0, cx);
    });
    vcx.run_until_parked();
    assert_eq!(CoreConfig::load().notification_volume, 0.0);

    let working_2 = ProgramRecord::new(
        "tests".into(),
        ProgramState::Working,
        None,
        Some("cargo".into()),
        Some("Testing".into()),
        None,
        None,
        3,
        3,
        0,
    );
    app.update_in(&mut vcx, |app, window, cx| {
        app.observe_program_attention(
            &view,
            &[ProgramStatusFrame::Update(ProgramDelta::new(
                "session-working".into(),
                3,
                0,
                vec![working_2],
                Vec::new(),
            ))],
            window,
            cx,
        );
    });
    assert_eq!(
        take_test_notifications().len(),
        1,
        "muting volume must not suppress desktop banner"
    );
    assert!(
        take_test_sound_volumes().is_empty(),
        "0% volume must silence activity sound"
    );
    let _ = source;
}

struct NoticeHostView;

impl Render for NoticeHostView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pos = cx.global::<Config>().notification_position;
        let pill = div()
            .w(px(120.))
            .h(px(32.))
            .child("Notice")
            .into_any_element();
        div()
            .relative()
            .w(px(600.))
            .h(px(400.))
            .when_some(crate::ui::notice::anchor(vec![pill], pos), |this, el| {
                this.child(el)
            })
    }
}

#[gpui_kit::test]
fn six_grid_notification_position_moves_rendered_anchor_and_persists(cx: &mut TestAppContext) {
    let _lock = Config::lock_config_file();
    pin_test_config_dir();
    let (settings, _creds, mut vcx) = crate::ui::settings::test_window::harness_standalone(cx);

    let host_window = cx.add_window(|_window, _cx| NoticeHostView);
    let mut host_vcx = VisualTestContext::from_window(host_window.into(), cx);

    let mut measure = |pos: NotificationPosition| -> Bounds<gpui_kit::Pixels> {
        settings.update(&mut vcx, |settings, cx| {
            settings.set_notification_position(pos, cx);
        });
        vcx.run_until_parked();
        assert_eq!(
            CoreConfig::load().notification_position,
            pos,
            "notification_position {pos:?} must persist immediately"
        );
        let _ = host_vcx.refresh();
        host_vcx.run_until_parked();
        host_vcx.update(|window, _| window.find("notice-anchor").bounds())
    };

    let tl = measure(NotificationPosition::TopLeft);
    let tc = measure(NotificationPosition::TopCenter);
    let tr = measure(NotificationPosition::TopRight);
    let bl = measure(NotificationPosition::BottomLeft);
    let bc = measure(NotificationPosition::BottomCenter);
    let br = measure(NotificationPosition::BottomRight);

    // Horizontal ordering: Left < Center < Right on both top and bottom rows.
    assert!(tl.origin.x < tc.origin.x && tc.origin.x < tr.origin.x);
    assert!(bl.origin.x < bc.origin.x && bc.origin.x < br.origin.x);
    // Vertical ordering: Top row is strictly above Bottom row.
    assert!(tl.origin.y < bl.origin.y);
    assert!(tc.origin.y < bc.origin.y);
    assert!(tr.origin.y < br.origin.y);
}

#[gpui_kit::test]
fn animate_blocked_tabs_toggle_and_reduce_motion_control_blocked_tab_animation(
    cx: &mut TestAppContext,
) {
    let _lock = Config::lock_config_file();
    pin_test_config_dir();

    let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
    let view = app.update(&mut vcx, |app, _| app.tabs[0].pane.terminals()[0].clone());

    let state = AgentSessionState {
        status: AgentStatus::Waiting,
        rich: true,
        turns: 1,
        ..Default::default()
    };
    DaemonMsg::Agent(Some(CLIAgent::OhMyPi))
        .encode(&mut streams[0])
        .unwrap();
    DaemonMsg::AgentStatus(Some(Box::new(state.clone())))
        .encode(&mut streams[0])
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        vcx.background_executor.run_until_parked();
        if view.read_with(&*vcx, |v, _| v.agent_session() == Some(state.clone())) {
            break;
        }
        assert!(Instant::now() < deadline, "waiting status never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }

    // Default: animate_blocked_tabs is on, motion is allowed.
    vcx.update(|_, cx| {
        cx.set_reduce_motion(false);
        assert!(LyrelApp::should_animate_blocked_tabs(cx));
    });

    // Toggling off in Settings takes effect immediately and persists.
    let settings = crate::ui::settings::test_window::open(&app, &mut vcx);
    settings.update(&mut vcx, |settings, cx| {
        settings.set_animate_blocked_tabs(false, cx);
    });
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        assert!(!LyrelApp::should_animate_blocked_tabs(cx));
    });
    assert!(!CoreConfig::load().animate_blocked_tabs);

    // Turning back on restores animation...
    settings.update(&mut vcx, |settings, cx| {
        settings.set_animate_blocked_tabs(true, cx);
    });
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        assert!(LyrelApp::should_animate_blocked_tabs(cx));
    });
    assert!(CoreConfig::load().animate_blocked_tabs);

    // ...while MotionPreference::Reduce overrides it without mutating the toggle.
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = MotionPreference::Reduce;
        crate::ui::motion::apply(cx);
        assert!(cx.global::<Config>().animate_blocked_tabs);
        assert!(!LyrelApp::should_animate_blocked_tabs(cx));
    });

    // Verify General settings page lays out the 6-grid positioner controls.
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::General, window, cx);
    });
    let _ = vcx.refresh();
    vcx.run_until_parked();
    vcx.update(|window, _| {
        assert!(
            window
                .find("settings-notification-position-grid")
                .bounds()
                .size
                .width
                > px(0.)
        );
        assert!(
            window
                .find("settings-notify-pos-top-left")
                .bounds()
                .size
                .width
                > px(0.)
        );
        assert!(
            window
                .find("settings-notify-pos-bottom-right")
                .bounds()
                .size
                .width
                > px(0.)
        );
    });
}
