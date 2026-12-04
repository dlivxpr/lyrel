//! Settings-window test rigs: the `LyrelApp`-backed `harness` for tests that
//! need shell integration, and a standalone rig that builds a
//! `SettingsWindow` directly from a [`SettingsContext`] over an in-memory
//! credential store — no `LyrelApp`, no OS keychain — for seam tests that
//! subscribe to [`SettingsEvent`] in place of the production bridge.
use crate::core::keychain::InMemoryCredentialStore;
use crate::ui::app::LyrelApp;
use crate::ui::settings::{SettingsSection, SettingsWindow};
use crate::ui::settings_window::{SettingsContext, SettingsEvent};
use gpui_kit::{AppContext, Entity, Subscription, TestAppContext, VisualTestContext, point, px};
use lyrel_insights::usage::accounts::SecretVault;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) fn harness(cx: &mut TestAppContext) -> (Entity<SettingsWindow>, VisualTestContext) {
    let (workspace, mut vcx) = crate::ui::app::test_window::harness(cx);
    let settings = open(&workspace, &mut vcx);
    (settings, vcx)
}

pub(crate) fn open(
    workspace: &Entity<LyrelApp>,
    vcx: &mut VisualTestContext,
) -> Entity<SettingsWindow> {
    workspace.update_in(vcx, |workspace, window, cx| {
        workspace.open_settings_section(SettingsSection::General, window, cx);
    });
    vcx.run_until_parked();
    workspace.read_with(vcx, |workspace, _| {
        workspace.settings.clone().expect("settings opened")
    })
}

/// A `SettingsWindow` standing alone: the window root is the settings entity
/// itself, fed by a [`SettingsContext`] whose credential seam is an
/// [`InMemoryCredentialStore`]. The returned store is the one the SSH and
/// usage pages read and write — nothing here can reach the OS keychain.
pub(crate) fn harness_standalone(
    cx: &mut TestAppContext,
) -> (
    Entity<SettingsWindow>,
    Arc<InMemoryCredentialStore>,
    VisualTestContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        #[cfg(test)]
        lyrel_workbench_editor::code_editor::drawio_document::test_support::mark_automated(cx);
        cx.set_global(lyrel_ui_base::config::Config::default());
        cx.set_global(lyrel_ui_base::presentation::SystemAppearance { dark: false });
        lyrel_ui_base::presets::load_registry(cx);
        crate::ui::theme::apply_theme(None, cx);
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, lyrel_core::host::local::shared());
        crate::ui::keymap::init(cx);
        crate::ui::windows::WindowRegistry::init(cx);
        crate::ui::notification_history::install_source_resolver(cx);
        crate::ui::scm_snapshot::install_scm_snapshot_source(cx);
    });
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let usage_vault: Arc<dyn SecretVault> = credentials.clone();
    let context_credentials = credentials.clone();
    let window = cx.add_window(|window, cx| {
        let context = SettingsContext {
            owner: window.window_handle(),
            initial_host: lyrel_ui_base::host_ops::HostId::LOCAL,
            shells: Rc::new(|_| Vec::new()),
            live_profiles: Rc::new(|_| std::collections::HashSet::new()),
            session_sources: Rc::new(|_, _| Vec::new()),
            live_sessions: Rc::new(|_| Vec::new()),
            session_scan: Rc::new(|_, _| None),
            credentials: context_credentials.clone(),
            usage_vault: usage_vault.clone(),
        };
        let location = (SettingsSection::General, point(px(0.), px(0.)));
        let view = cx.new(|cx| SettingsWindow::new(context, location, window, cx));
        gpui_kit::component::Root::new(view, window, cx)
    });
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.background_executor.run_until_parked();
    let view = window
        .update(cx, |root, _, _| {
            root.view()
                .clone()
                .downcast::<SettingsWindow>()
                .expect("the window root wraps the settings window")
        })
        .unwrap();
    let vcx = VisualTestContext::from_window(window.into(), cx);
    (view, credentials, vcx)
}

/// Records every event the standalone window emits, in place of the
/// production bridge. The subscription lives as long as the returned value.
pub(crate) fn record_events(
    view: &Entity<SettingsWindow>,
    cx: &mut TestAppContext,
) -> (Rc<RefCell<Vec<SettingsEvent>>>, Subscription) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let record = log.clone();
    let subscription = cx.update(|cx| {
        cx.subscribe(view, move |_, event, _| {
            record.borrow_mut().push(event.clone())
        })
    });
    (log, subscription)
}

/// The `config.json` the scratch config dir would hold, if anything saved it.
fn config_json_on_disk() -> Option<String> {
    let path = lyrel_core::core::config::config_path("config.json")?;
    std::fs::read_to_string(path).ok()
}

#[cfg(test)]
mod standalone_tests {
    use super::*;
    use gpui_kit::TestAppContext;

    /// Recording a shortcut must ask the shell to rebind through the event,
    /// not reach for the keymap itself — the standalone window has no shell,
    /// so the event is the observable effect.
    #[gpui_kit::test]
    fn recording_a_shortcut_emits_the_rebind_event(cx: &mut TestAppContext) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        let (events, _sub) = record_events(&view, cx);
        view.update_in(&mut vcx, |view, window, cx| {
            view.select_settings_section(SettingsSection::Keybindings, cx);
            view.start_recording_key("NewTab".to_string(), window, cx);
        });
        vcx.simulate_keystrokes("secondary-shift-f9");
        // The commit lands after `RECORD_COMMIT_DELAY_MS`; pump real time the
        // way the shell-backed recording tests do.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            vcx.background_executor.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(20));
            let done = events
                .borrow()
                .iter()
                .any(|event| matches!(event, SettingsEvent::RebindKeymap));
            if done || std::time::Instant::now() > until {
                break;
            }
        }
        let binding = vcx.update(|_, cx| {
            serde_json::to_value(
                cx.global::<lyrel_ui_base::config::Config>()
                    .keybindings
                    .get("NewTab"),
            )
            .expect("a binding serializes")
        });
        assert_eq!(
            binding,
            serde_json::json!(["secondary-shift-f9"]),
            "the recorded chord is persisted into the config"
        );
        assert!(
            events
                .borrow()
                .iter()
                .any(|event| matches!(event, SettingsEvent::RebindKeymap)),
            "the rebind request must reach the shell through SettingsEvent"
        );
        view.update_in(&mut vcx, |view, _, _| {
            assert!(
                !view.recording_shortcut(),
                "capture ends once the chord commits"
            );
        });
    }

    /// Arrowing through a theme slot menu previews the highlighted preset in
    /// memory only: no `config.json` write until the pick is confirmed, and
    /// the slots the preview replaced come back when the menu closes without
    /// one. The subscribing "bridge" below stands in for
    /// `src/ui/app/settings_bridge.rs`, which is what persists on
    /// `ApplyTheme { persist: true }`.
    #[gpui_kit::test]
    fn theme_menu_preview_restores_on_cancel_and_persists_on_confirm(cx: &mut TestAppContext) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        let (events, _events_sub) = record_events(&view, cx);
        // The bridge half of the seam: repaint nothing here, only save on a
        // committed apply.
        let _bridge_sub = cx.update(|cx| {
            cx.subscribe(&view, |_, event, cx| {
                if let SettingsEvent::ApplyTheme { persist: true, .. } = event {
                    cx.global::<lyrel_ui_base::config::Config>()
                        .try_save()
                        .expect("the scratch config saves");
                }
            })
        });

        let original = vcx.update(|_, cx| {
            cx.global_mut::<lyrel_ui_base::config::Config>()
                .theme_preset = "dark".to_string();
            "dark".to_string()
        });
        view.update_in(&mut vcx, |view, window, cx| {
            view.open_settings_section(SettingsSection::Appearance, window, cx);
            view.toggle_settings_menu("theme-slot-dark".into(), 0, false, window, cx);
        });
        // Preview: arrow down twice — dark → dracula → harbor — nothing saved.
        view.update_in(&mut vcx, |view, _, cx| {
            view.move_theme_menu_highlight(true, true, cx);
            view.move_theme_menu_highlight(true, true, cx);
        });
        let previewed = vcx.update(|_, cx| lyrel_ui_base::presentation::effective_preset_id(cx));
        assert_eq!(previewed, "harbor", "the highlight lives in memory");
        assert!(
            events
                .borrow()
                .iter()
                .any(|event| matches!(event, SettingsEvent::ApplyTheme { persist: false, .. })),
            "each arrow emits the non-persisting preview apply"
        );
        assert!(
            !events
                .borrow()
                .iter()
                .any(|event| matches!(event, SettingsEvent::ApplyTheme { persist: true, .. })),
            "previews never ask for a save"
        );
        let on_disk = config_json_on_disk().unwrap_or_default();
        assert!(
            !on_disk.contains("harbor"),
            "arrowing through the menu must not write config.json"
        );
        view.update(&mut vcx, |view, cx| view.persist_settings_config(cx));
        let saved: serde_json::Value = serde_json::from_str(
            &config_json_on_disk().expect("saving another setting writes config.json"),
        )
        .unwrap();
        assert_eq!(
            saved["theme_preset"], original,
            "unconfirmed preview must not be serialized"
        );

        // Cancel: closing the menu without a pick puts the original back.
        view.update_in(&mut vcx, |view, window, cx| {
            view.close_settings_menu(window, cx);
        });
        let restored = vcx.update(|_, cx| {
            cx.global::<lyrel_ui_base::config::Config>()
                .theme_preset
                .clone()
        });
        assert_eq!(restored, original, "cancel restores the applied preset");
        assert!(
            config_json_on_disk()
                .unwrap_or_default()
                .contains("\"dark\"")
                || config_json_on_disk().is_none(),
            "a cancel still writes nothing"
        );

        // Confirm: Escape's counterpart — Enter — commits the highlighted
        // preset, and only that write reaches config.json.
        view.update_in(&mut vcx, |view, window, cx| {
            view.toggle_settings_menu("theme-slot-dark".into(), 0, false, window, cx);
            view.move_theme_menu_highlight(true, true, cx);
            // What the popover's Enter handler runs:
            view.close_settings_menu(window, cx);
            view.pick_slot_theme(true, "dracula", window, cx);
        });
        let committed = vcx.update(|_, cx| {
            cx.global::<lyrel_ui_base::config::Config>()
                .theme_preset
                .clone()
        });
        assert_eq!(committed, "dracula", "the confirmed pick sticks");
        assert!(
            config_json_on_disk().is_some_and(|json| json.contains("dracula")),
            "the confirming pick is what writes config.json"
        );
        assert!(
            events
                .borrow()
                .iter()
                .any(|event| matches!(event, SettingsEvent::ApplyTheme { persist: true, .. })),
            "the commit asks the shell to persist"
        );
    }

    /// A live preview from the inactive slot must not change the active
    /// slot when the inactive selection is confirmed and saved.
    #[gpui_kit::test]
    fn system_mode_confirm_restores_the_previewed_slot_before_writing_its_own(
        cx: &mut TestAppContext,
    ) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        let (events, _events_sub) = record_events(&view, cx);
        let _bridge_sub = cx.update(|cx| {
            cx.subscribe(&view, |_, event, cx| {
                if let SettingsEvent::ApplyTheme { persist: true, .. } = event {
                    cx.global::<lyrel_ui_base::config::Config>()
                        .try_save()
                        .expect("the scratch config saves");
                }
            })
        });

        // System mode with the OS in light appearance: the light slot is what
        // shows, and both slots start out distinct.
        vcx.update(|_, cx| {
            let cfg = cx.global_mut::<lyrel_ui_base::config::Config>();
            cfg.theme_follow_system = true;
            cfg.theme_preset_light = "one_light".to_string();
            cfg.theme_preset_dark = "dark".to_string();
        });
        view.update_in(&mut vcx, |view, window, cx| {
            view.open_settings_section(SettingsSection::Appearance, window, cx);
            // The dark slot's menu, opened while the OS shows the light slot.
            view.toggle_settings_menu("theme-slot-dark".into(), 0, false, window, cx);
            view.move_theme_menu_highlight(true, true, cx);
        });
        let previewed = vcx.update(|_, cx| lyrel_ui_base::presentation::effective_preset_id(cx));
        assert_ne!(
            previewed, "one_light",
            "previewing the dark menu shows through the OS-active light slot"
        );
        assert!(
            !events
                .borrow()
                .iter()
                .any(|event| matches!(event, SettingsEvent::ApplyTheme { persist: true, .. })),
            "the preview still asks for no save"
        );

        // The popover's Enter, without its close: the confirm itself must put
        // the previewed slot back before the pick lands.
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, "dracula", window, cx);
        });
        let (light, dark) = vcx.update(|_, cx| {
            let cfg = cx.global::<lyrel_ui_base::config::Config>();
            (
                cfg.theme_preset_light.clone(),
                cfg.theme_preset_dark.clone(),
            )
        });
        assert_eq!(
            light, "one_light",
            "the previewed slot is restored, not persisted"
        );
        assert_eq!(dark, "dracula", "the confirmed pick lands in its own slot");
        let on_disk = config_json_on_disk().expect("the confirm saved config.json");
        assert!(
            on_disk.contains("one_light"),
            "the saved config keeps the light slot's real theme: {on_disk}"
        );
        assert!(
            on_disk.contains("dracula"),
            "the saved config carries the confirmed dark pick: {on_disk}"
        );
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::config::MotionPreference;
    use lyrel_ui_base::config::Config;
    use std::time::Duration;

    fn set_motion(vcx: &mut VisualTestContext, preference: MotionPreference) {
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().motion_preference = preference;
            crate::ui::motion::apply(cx);
        });
        vcx.run_until_parked();
    }

    fn settle_frames(vcx: &mut VisualTestContext, advance_ms: u64) -> usize {
        if advance_ms > 0 {
            vcx.executor()
                .advance_clock(Duration::from_millis(advance_ms));
            vcx.run_until_parked();
        }
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            window.simulate_next_frame(cx)
        })
    }

    /// Clicking a different Settings section glides the shared sidebar pill
    /// (`140ms` base `ease_out_quint`, scaled by speed tier) while switching
    /// the ready section body immediately on frame 0; `Off` settles in 0 frames.
    #[gpui_kit::test]
    fn settings_nav_pill_glides_while_section_body_switches_immediately(cx: &mut TestAppContext) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        set_motion(&mut vcx, MotionPreference::Allow);

        // Initial render on General settles cleanly with the pill at General.
        assert_eq!(settle_frames(&mut vcx, 0), 0);
        let initial_y =
            vcx.update(|window, _| window.find("settings-nav-pill").bounds().origin.y.as_f32());

        // Switch to Terminal via pointer: section body is immediately Terminal,
        // while the pill begins gliding toward Terminal's row.
        view.update_in(&mut vcx, |view, window, cx| {
            view.navigate_settings(SettingsSection::Terminal, None, window, cx);
        });
        let (frame0_y, frame0_scheduled, terminal_body_immediate) = vcx.update(|window, cx| {
            window.render_frame(cx);
            let y = window.find("settings-nav-pill").bounds().origin.y.as_f32();
            let scheduled = window.simulate_next_frame(cx);
            let section = view
                .read(cx)
                .active_settings()
                .unwrap()
                .navigation
                .section();
            (y, scheduled, section == SettingsSection::Terminal)
        });
        assert!(
            terminal_body_immediate,
            "ready Settings section body must switch immediately on frame 0"
        );
        assert!(
            frame0_scheduled > 0,
            "sidebar pill must schedule animation frames under Normal motion"
        );
        assert!(
            (frame0_y - initial_y).abs() < 1.0,
            "frame 0 starts at the previous pill position"
        );

        // Mid-flight at 70ms (half of 140ms): strictly between start and target.
        vcx.executor().advance_clock(Duration::from_millis(70));
        vcx.run_until_parked();
        let (mid_y, mid_scheduled) = vcx.update(|window, cx| {
            window.render_frame(cx);
            let y = window.find("settings-nav-pill").bounds().origin.y.as_f32();
            (y, window.simulate_next_frame(cx))
        });
        assert!(
            mid_scheduled > 0,
            "pill should still be in flight at 70ms under Normal (140ms)"
        );
        // Terminal is index 3 (General=0, Appearance=1, Toolbar=2, Terminal=3) -> +87px
        let expected_target_y = initial_y + 3.0 * 29.0;
        assert!(
            mid_y > initial_y + 5.0 && mid_y < expected_target_y - 1.0,
            "mid-flight pill y ({mid_y}) must lie between {initial_y} and {expected_target_y}"
        );

        // After 160ms total, pill settles at exact target with 0 trailing frames.
        let trailing = settle_frames(&mut vcx, 120);
        assert_eq!(trailing, 0, "settled pill must schedule 0 trailing frames");
        let settled_y =
            vcx.update(|window, _| window.find("settings-nav-pill").bounds().origin.y.as_f32());
        assert!(
            (settled_y - expected_target_y).abs() < 1.0,
            "settled pill y ({settled_y}) must land on Terminal row ({expected_target_y})"
        );

        // Snappy (0.5x -> 70ms): settles by 80ms.
        set_motion(&mut vcx, MotionPreference::Snappy);
        view.update_in(&mut vcx, |view, window, cx| {
            view.navigate_settings(SettingsSection::General, None, window, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        assert_eq!(
            settle_frames(&mut vcx, 80),
            0,
            "Snappy (0.5x) pill must settle within 80ms"
        );

        // Off (Reduce): settles in 0 animation frames immediately at destination.
        set_motion(&mut vcx, MotionPreference::Reduce);
        view.update_in(&mut vcx, |view, window, cx| {
            view.navigate_settings(SettingsSection::About, None, window, cx);
        });
        let off_y = vcx.update(|window, cx| {
            window.render_frame(cx);
            window.find("settings-nav-pill").bounds().origin.y.as_f32()
        });
        let about_y = initial_y + 12.0 * 29.0;
        assert!(
            (off_y - about_y).abs() < 1.0,
            "Off must place pill directly at About row ({about_y}), got {off_y}"
        );
        assert_eq!(
            settle_frames(&mut vcx, 0),
            0,
            "Off must settle nav pill in 0 animation frames without advancing the clock"
        );
    }

    /// Keyboard navigation accelerates the sidebar pill by `KEYBOARD_SCALE (0.7x)`
    /// (~98ms under Normal vs 140ms pointer), and returning from search snaps
    /// cleanly without flying in from the previous section.
    #[gpui_kit::test]
    fn settings_nav_pill_keyboard_acceleration_and_search_snap_guard(cx: &mut TestAppContext) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        set_motion(&mut vcx, MotionPreference::Allow);
        assert_eq!(settle_frames(&mut vcx, 0), 0);
        let general_y =
            vcx.update(|window, _| window.find("settings-nav-pill").bounds().origin.y.as_f32());

        // Keyboard navigation from General -> Terminal (~98ms under Normal).
        view.update_in(&mut vcx, |view, window, cx| {
            if let Some(s) = view.active_settings_mut() {
                s.navigation.mark_keyboard_navigation(true);
            }
            view.navigate_settings(SettingsSection::Terminal, None, window, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        // At 105ms, keyboard-scaled (98ms) transition has already settled (0 frames),
        // whereas a 140ms pointer transition would still be running.
        assert_eq!(
            settle_frames(&mut vcx, 105),
            0,
            "keyboard nav pill (0.7x = 98ms) must settle by 105ms under Normal"
        );

        // Search hides the pill; navigating out of search snaps directly in 0 frames.
        view.update_in(&mut vcx, |view, window, cx| {
            let search = view.active_settings().unwrap().navigation.search().clone();
            search.update(cx, |s, cx| s.set_value("font", window, cx));
            view.autoselect_settings_search(cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("settings-nav-pill").is_none(),
                "nav pill must be hidden while searching"
            );
        });
        view.update_in(&mut vcx, |view, window, cx| {
            view.navigate_settings(SettingsSection::About, None, window, cx);
        });
        let snapped_y = vcx.update(|window, cx| {
            window.render_frame(cx);
            window.find("settings-nav-pill").bounds().origin.y.as_f32()
        });
        let about_y = general_y + 12.0 * 29.0;
        assert!(
            (snapped_y - about_y).abs() < 1.0,
            "returning from hidden search state must snap pill directly to About ({about_y}), got {snapped_y}"
        );
        assert_eq!(
            settle_frames(&mut vcx, 0),
            0,
            "snapped pill after search must schedule 0 animation frames without advancing the clock"
        );
    }

    /// Expanding and collapsing the Appearance theme-editor card transitions its
    /// disclosure frame (`200ms` base `ease_out_quint`), reverses smoothly
    /// mid-flight, preserves draft/editor state, scales by speed tier, and
    /// settles in 0 animation frames under `Off`.
    #[gpui_kit::test]
    fn theme_editor_card_disclosure_transitions_reverses_and_respects_motion_tiers(
        cx: &mut TestAppContext,
    ) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        set_motion(&mut vcx, MotionPreference::Allow);

        // Start on Appearance with built-in dark theme (editor collapsed).
        let custom_id = vcx.update(|_, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.theme_follow_system = false;
            cfg.theme_preset = "dark".to_string();
            let base = lyrel_ui_base::presets::by_id(cx, "dark");
            let id = lyrel_ui_base::presets::fork_to_file(&base).expect("fork custom theme");
            lyrel_ui_base::presets::load_registry(cx);
            id
        });
        view.update_in(&mut vcx, |view, window, cx| {
            view.open_settings_section(SettingsSection::Appearance, window, cx);
        });
        assert_eq!(settle_frames(&mut vcx, 200), 0);
        vcx.update(|window, _| {
            assert!(
                window
                    .try_find("settings-theme-editor-disclosure")
                    .is_none(),
                "built-in theme must keep theme-editor disclosure unmounted"
            );
        });

        // Expand by picking the custom editable theme (200ms Normal).
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, &custom_id, window, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.simulate_next_frame(cx) > 0,
                "expanding theme-editor disclosure must animate under Normal"
            );
        });

        // Mid-flight at 60ms: height is strictly between 0 and settled height.
        vcx.executor().advance_clock(Duration::from_millis(60));
        vcx.run_until_parked();
        let mid_expand_h = vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
            window
                .find("settings-theme-editor-disclosure")
                .bounds()
                .size
                .height
                .as_f32()
        });
        assert!(
            mid_expand_h > 1.0,
            "mid-flight expand height ({mid_expand_h}) must be > 0"
        );

        // Settle after 240ms total: 0 trailing frames, full settled height.
        assert_eq!(settle_frames(&mut vcx, 200), 0);
        let settled_h = vcx.update(|window, _| {
            window
                .find("settings-theme-editor-disclosure")
                .bounds()
                .size
                .height
                .as_f32()
        });
        assert!(
            mid_expand_h < settled_h - 1.0,
            "mid-flight expand height ({mid_expand_h}) must be strictly less than settled height ({settled_h})"
        );

        // Collapse by switching back to built-in dark theme, then reverse mid-flight.
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, "dark", window, cx);
        });
        vcx.executor().advance_clock(Duration::from_millis(60));
        vcx.run_until_parked();
        let mid_collapse_h = vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
            window
                .find("settings-theme-editor-disclosure")
                .bounds()
                .size
                .height
                .as_f32()
        });
        assert!(
            mid_collapse_h > 1.0 && mid_collapse_h < settled_h - 1.0,
            "mid-flight collapse height ({mid_collapse_h}) must lie strictly between 0 and {settled_h}"
        );

        // Reverse mid-flight back to custom theme: settles back to open with intact editor/draft.
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, &custom_id, window, cx);
        });
        assert_eq!(settle_frames(&mut vcx, 260), 0);
        vcx.update(|window, _| {
            assert!(
                window
                    .try_find("settings-theme-editor-disclosure")
                    .is_some()
            );
        });
        view.update_in(&mut vcx, |view, window, cx| {
            view.set_active_theme_dark(false, window, cx);
            assert!(
                view.theme_draft_dirty(),
                "theme editor draft state remains intact after mid-flight reversal"
            );
            view.cancel_theme_draft(window, cx);
        });

        // Finish a full collapse and verify it unmounts cleanly.
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, "dark", window, cx);
        });
        assert_eq!(settle_frames(&mut vcx, 260), 0);
        vcx.update(|window, _| {
            assert!(
                window
                    .try_find("settings-theme-editor-disclosure")
                    .is_none(),
                "fully collapsed theme-editor disclosure must unmount"
            );
        });

        // Snappy (0.5x -> 100ms): settles within 110ms.
        set_motion(&mut vcx, MotionPreference::Snappy);
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, &custom_id, window, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        assert_eq!(
            settle_frames(&mut vcx, 110),
            0,
            "Snappy (0.5x) theme-editor disclosure must settle within 110ms"
        );

        // Off (Reduce): settles in 0 animation frames without advancing the clock.
        set_motion(&mut vcx, MotionPreference::Reduce);
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, "dark", window, cx);
        });
        assert_eq!(settle_frames(&mut vcx, 0), 0);
        vcx.update(|window, _| {
            assert!(
                window
                    .try_find("settings-theme-editor-disclosure")
                    .is_none()
            );
        });
        view.update_in(&mut vcx, |view, window, cx| {
            view.pick_slot_theme(true, &custom_id, window, cx);
        });
        assert_eq!(settle_frames(&mut vcx, 0), 0);
        vcx.update(|window, _| {
            let h = window
                .find("settings-theme-editor-disclosure")
                .bounds()
                .size
                .height
                .as_f32();
            assert!(
                (h - settled_h).abs() < 2.0,
                "Off must immediately expand to settled height ({settled_h}), got {h}"
            );
        });
    }

    /// Switching time ranges in Statistics smoothly interpolates token
    /// composition bar widths in place (`200ms` base `CARD_EXPAND_MS`), scales
    /// by speed tier, and settles in 0 animation frames under `Off`.
    #[gpui_kit::test]
    fn statistics_chart_bars_interpolate_across_range_changes_and_settle_under_off(
        cx: &mut TestAppContext,
    ) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        set_motion(&mut vcx, MotionPreference::Allow);

        // Seed two days of native usage with very different input/output ratios:
        // Today: 90 input / 10 output (90% input)
        // 3 days ago: 10 input / 90 output (combined LastSevenDays -> 50% input)
        let temp = tempfile::tempdir().expect("scratch statistics dir");
        std::fs::create_dir(temp.path().join("sessions")).unwrap();
        let today_ts = chrono::Utc::now().to_rfc3339();
        let earlier_ts = (chrono::Utc::now() - chrono::Duration::days(3)).to_rfc3339();
        let sample = format!(
            concat!(
                "{{\"type\":\"session\",\"version\":3,\"id\":\"motion-stats\",\"timestamp\":\"{earlier}\",\"cwd\":\"/work\"}}\n",
                "{{\"type\":\"model_usage\",\"id\":\"c1\",\"timestamp\":\"{earlier}\",\"provider\":\"test\",\"model\":\"fixture\",\"usage\":{{\"input\":10,\"output\":90,\"cacheRead\":0,\"cacheWrite\":0,\"totalTokens\":100,\"cost\":{{\"total\":0.1}}}}}}\n",
                "{{\"type\":\"model_usage\",\"id\":\"c2\",\"timestamp\":\"{today}\",\"provider\":\"test\",\"model\":\"fixture\",\"usage\":{{\"input\":90,\"output\":10,\"cacheRead\":0,\"cacheWrite\":0,\"totalTokens\":100,\"cost\":{{\"total\":0.9}}}}}}\n",
            ),
            earlier = earlier_ts,
            today = today_ts,
        );
        std::fs::write(temp.path().join("sessions/native.jsonl"), sample).unwrap();
        vcx.update(|_, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.agent_launch.insert(
                "omp".into(),
                format!(
                    "OMP_PROFILE=default PI_CODING_AGENT_DIR='{}' omp",
                    temp.path().display()
                ),
            );
            cfg.agent_launch.insert(
                "kimi".into(),
                format!(
                    "KIMI_CODE_HOME='{}' kimi",
                    temp.path().join("kimi").display()
                ),
            );
            cfg.agent_launch.insert(
                "opencode".into(),
                format!("'{}/missing/opencode'", temp.path().display()),
            );
            cfg.agent_launch.insert(
                "pi".into(),
                format!(
                    "PI_CODING_AGENT_DIR='{}' pi --session-dir '{}'",
                    temp.path().join("pi-agent").display(),
                    temp.path().join("pi-sessions").display()
                ),
            );
            cfg.agent_launch.insert(
                "hermes".into(),
                format!("HERMES_HOME='{}' hermes --safe-mode", temp.path().display()),
            );
        });

        let wait_loaded = |vcx: &mut VisualTestContext, view: &Entity<SettingsWindow>| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                let waiting =
                    vcx.update(|_, cx| view.read(cx).active_settings().unwrap().statistics.loading);
                if !waiting {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "statistics load did not settle"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        view.update_in(&mut vcx, |view, window, cx| {
            view.open_settings_section(SettingsSection::Statistics, window, cx);
            view.select_statistics_period(lyrel_insights::statistics::Period::Today, cx);
        });
        wait_loaded(&mut vcx, &view);
        assert_eq!(settle_frames(&mut vcx, 260), 0);

        let today_input_w = vcx.update(|window, _| {
            window
                .find("statistics-composition-segment-0")
                .bounds()
                .size
                .width
                .as_f32()
        });
        assert!(
            today_input_w > 10.0,
            "today input segment must have positive width"
        );

        // Switch range Today (90% input) -> LastSevenDays (50% input): animates over 200ms.
        view.update_in(&mut vcx, |view, _, cx| {
            view.select_statistics_period(lyrel_insights::statistics::Period::LastSevenDays, cx);
        });
        wait_loaded(&mut vcx, &view);
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.simulate_next_frame(cx) > 0,
                "changing Statistics range must animate composition bar under Normal"
            );
        });

        vcx.executor().advance_clock(Duration::from_millis(60));
        vcx.run_until_parked();
        let mid_w = vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
            window
                .find("statistics-composition-segment-0")
                .bounds()
                .size
                .width
                .as_f32()
        });

        assert_eq!(settle_frames(&mut vcx, 200), 0);
        let week_input_w = vcx.update(|window, _| {
            window
                .find("statistics-composition-segment-0")
                .bounds()
                .size
                .width
                .as_f32()
        });
        assert!(
            week_input_w < today_input_w - 5.0,
            "LastSevenDays input width ({week_input_w}) should be smaller than Today ({today_input_w})"
        );
        assert!(
            mid_w < today_input_w - 1.0 && mid_w > week_input_w + 1.0,
            "mid-flight width ({mid_w}) must lie strictly between {today_input_w} and {week_input_w}"
        );

        // Snappy (0.5x -> 100ms): settles within 110ms.
        set_motion(&mut vcx, MotionPreference::Snappy);
        view.update_in(&mut vcx, |view, _, cx| {
            view.select_statistics_period(lyrel_insights::statistics::Period::Today, cx);
        });
        wait_loaded(&mut vcx, &view);
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        assert_eq!(
            settle_frames(&mut vcx, 110),
            0,
            "Snappy (0.5x) Statistics bar transition must settle within 110ms"
        );

        // Off (Reduce): settles in 0 animation frames directly at new ratio.
        set_motion(&mut vcx, MotionPreference::Reduce);
        view.update_in(&mut vcx, |view, _, cx| {
            view.select_statistics_period(lyrel_insights::statistics::Period::LastSevenDays, cx);
        });
        wait_loaded(&mut vcx, &view);
        assert_eq!(settle_frames(&mut vcx, 0), 0);
        let off_w = vcx.update(|window, _| {
            window
                .find("statistics-composition-segment-0")
                .bounds()
                .size
                .width
                .as_f32()
        });
        assert!(
            (off_w - week_input_w).abs() < 1.5,
            "Off must land immediately on target width ({week_input_w}), got {off_w}"
        );
    }

    /// Updating a Usage account's quota pool ratio smoothly interpolates its
    /// progress bar width (`200ms` base `CARD_EXPAND_MS`), scales by speed tier,
    /// and settles in 0 animation frames under `Off`.
    #[gpui_kit::test]
    fn usage_quota_progress_bar_interpolates_on_refresh_and_settles_under_off(
        cx: &mut TestAppContext,
    ) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        set_motion(&mut vcx, MotionPreference::Allow);

        view.update_in(&mut vcx, |view, window, cx| {
            view.open_settings_section(SettingsSection::Usage, window, cx);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let loading = vcx.update(|_, cx| crate::ui::settings::usage::test_usage_loading(cx));
            if !loading {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "initial usage load did not settle"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(settle_frames(&mut vcx, 200), 0);

        // Seed 80% remaining quota and settle.
        let account_id = vcx.update(|_, cx| {
            crate::ui::settings::usage::seed_test_usage_pool_remaining(cx, None, "80", "100")
        });
        let bar_id = gpui_kit::SharedString::from(format!("usage-pool-bar-{account_id}-0"));
        assert_eq!(settle_frames(&mut vcx, 260), 0);
        let initial_w =
            vcx.update(|window, _| window.find(bar_id.clone()).bounds().size.width.as_f32());
        assert!(
            initial_w > 20.0,
            "initial 80% quota bar must have positive width"
        );

        // Refresh quota to 20% remaining: animates smoothly over 200ms.
        vcx.update(|_, cx| {
            crate::ui::settings::usage::seed_test_usage_pool_remaining(
                cx,
                Some(account_id),
                "20",
                "100",
            );
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.simulate_next_frame(cx) > 0,
                "updating Usage quota ratio must animate progress bar under Normal"
            );
        });

        vcx.executor().advance_clock(Duration::from_millis(60));
        vcx.run_until_parked();
        let mid_w = vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
            window.find(bar_id.clone()).bounds().size.width.as_f32()
        });

        assert_eq!(settle_frames(&mut vcx, 200), 0);
        let low_w =
            vcx.update(|window, _| window.find(bar_id.clone()).bounds().size.width.as_f32());
        assert!(
            low_w < initial_w * 0.5,
            "20% bar ({low_w}) must be much narrower than 80% bar ({initial_w})"
        );
        assert!(
            mid_w < initial_w - 2.0 && mid_w > low_w + 2.0,
            "mid-flight quota width ({mid_w}) must lie strictly between {initial_w} and {low_w}"
        );

        // Snappy (0.5x -> 100ms): settles within 110ms.
        set_motion(&mut vcx, MotionPreference::Snappy);
        vcx.update(|_, cx| {
            crate::ui::settings::usage::seed_test_usage_pool_remaining(
                cx,
                Some(account_id),
                "80",
                "100",
            );
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        assert_eq!(
            settle_frames(&mut vcx, 110),
            0,
            "Snappy (0.5x) Usage quota bar must settle within 110ms"
        );

        // Off (Reduce): settles in 0 animation frames immediately at 20% width.
        set_motion(&mut vcx, MotionPreference::Reduce);
        vcx.update(|_, cx| {
            crate::ui::settings::usage::seed_test_usage_pool_remaining(
                cx,
                Some(account_id),
                "20",
                "100",
            );
        });
        assert_eq!(settle_frames(&mut vcx, 0), 0);
        let off_w =
            vcx.update(|window, _| window.find(bar_id.clone()).bounds().size.width.as_f32());
        assert!(
            (off_w - low_w).abs() < 1.5,
            "Off must land immediately on 20% quota width ({low_w}), got {off_w}"
        );
    }

    #[gpui_kit::test]
    fn settings_nav_pill_matches_actual_selected_tab_bounds(cx: &mut TestAppContext) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        set_motion(&mut vcx, MotionPreference::Reduce);

        for section in [
            SettingsSection::General,
            SettingsSection::Toolbar,
            SettingsSection::KeyboardMouse,
            SettingsSection::About,
        ] {
            view.update_in(&mut vcx, |view, window, cx| {
                view.open_settings_section(section, window, cx);
            });
            assert_eq!(settle_frames(&mut vcx, 0), 0);
            let label_id = gpui_kit::SharedString::from(format!(
                "settings-nav-label-{}",
                section.profile_label()
            ));
            let (pill_bounds, label_bounds) = vcx.update(|window, _| {
                (
                    window.find("settings-nav-pill").bounds(),
                    window.find(label_id).bounds(),
                )
            });
            let top_space = label_bounds.origin.y.as_f32() - pill_bounds.origin.y.as_f32();
            let bottom_space = (pill_bounds.origin.y + pill_bounds.size.height).as_f32()
                - (label_bounds.origin.y + label_bounds.size.height).as_f32();
            assert!(
                (top_space - bottom_space).abs() <= 1.0 && top_space >= 0.0 && bottom_space >= 0.0,
                "section {}: nav pill must vertically center label (top_space={top_space:.2}, bottom_space={bottom_space:.2}, pill={pill_bounds:?}, label={label_bounds:?})",
                section.profile_label()
            );
        }
    }

    #[gpui_kit::test]
    fn keybindings_back_button_click_returns_to_keyboard_mouse(cx: &mut TestAppContext) {
        let (view, _store, mut vcx) = harness_standalone(cx);
        view.update_in(&mut vcx, |view, window, cx| {
            view.open_settings_section(SettingsSection::Keybindings, window, cx);
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });
        let back_bounds = vcx.update(|window, _| window.find("settings-back").bounds());
        vcx.simulate_click(back_bounds.center(), gpui_kit::Modifiers::none());
        vcx.run_until_parked();
        let section = view.read_with(&vcx, |view, _| {
            view.active_settings().unwrap().navigation.section()
        });
        assert!(
            section == SettingsSection::KeyboardMouse,
            "clicking settings-back at {:?} must return to KeyboardMouse, stayed on {}",
            back_bounds.center(),
            section.profile_label()
        );
    }
}
