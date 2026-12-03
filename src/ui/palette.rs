//! Search Everywhere's chord opens the palette from wherever focus is, and an
//! open palette keeps every workspace key for itself.
//!
//! Both run in a keystroke interceptor, which gpui calls before it matches a
//! single binding. Bound the ordinary way the chord missed focus in the
//! Settings window (its own window, whose tree has no palette listeners), and
//! while the palette was open any app binding it did not handle — ⌘D, ⌘W,
//! ⌘1 — fell through to the workspace behind it.

use gpui_kit::{
    Action, App, Entity, Global, KeyBinding, Keystroke, KeystrokeEvent, Subscription, Window,
};

use crate::ui::app::LyrelApp;
use crate::ui::search::{KEY_CONTEXT, SearchTab};
use crate::ui::settings_window::SettingsWindow;
use lyrel_ui_base::actions::{
    EditorGoToSymbol, HideApp, MinimizeWindow, QuickOpenFile, Quit, TogglePalette,
};

struct Interceptor {
    _sub: Subscription,
}
impl Global for Interceptor {}

pub(crate) fn init(cx: &mut App) {
    if cx.has_global::<Interceptor>() {
        return;
    }
    let sub = cx.intercept_keystrokes(intercept);
    cx.set_global(Interceptor { _sub: sub });
}

/// Whether `ks` is `TogglePalette`'s chord as the keymap has it now, so a
/// rebinding moves it and an unbound one opens nothing.
fn is_palette_chord(ks: &Keystroke, cx: &App) -> bool {
    cx.key_bindings()
        .borrow()
        .bindings_for_action(&TogglePalette)
        .any(|b| matches!(b.keystrokes(), [only] if ks.should_match(only)))
}

/// The query field's own editing chords, which the modal rule leaves alone.
/// Shift only with Z (redo): ⌘⇧A is New Agent Tab on macOS, and any other
/// shifted letter is the workspace's to bind.
fn edits_text(ks: &Keystroke, cx: &App) -> bool {
    let m = &ks.modifiers;
    m.secondary(cx)
        && !m.alt
        && match ks.key.as_str() {
            "a" | "c" | "v" | "x" => !m.shift,
            "z" => true,
            _ => false,
        }
}

fn recording_a_shortcut(app: &Entity<LyrelApp>, cx: &App) -> bool {
    app.read(cx)
        .settings
        .as_ref()
        .is_some_and(|view| view.read(cx).recording_shortcut())
        || app
            .read(cx)
            .search
            .view()
            .is_some_and(|view| view.read(cx).is_recording_shortcut())
}

fn intercept(ev: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    let Some(view) = window
        .root::<gpui_kit::component::Root>()
        .flatten()
        .map(|root| root.read(cx).view().clone())
    else {
        return;
    };
    let ks = &ev.keystroke;
    if let Ok(settings) = view.clone().downcast::<SettingsWindow>() {
        from_settings(&settings, ks, cx);
        return;
    }
    let Ok(app) = view.downcast::<LyrelApp>() else {
        return;
    };
    // Recording a keybinding takes every key, the palette's included.
    if recording_a_shortcut(&app, cx) {
        return;
    }
    if is_palette_chord(ks, cx) {
        cx.stop_propagation();
        app.update(cx, |app, cx| app.toggle_search(window, cx));
        return;
    }
    let Some(search) = app.read(cx).search.view() else {
        return;
    };
    // Focus got out from under the palette: the key would land behind it.
    if !ev.context_stack.iter().any(|c| c.contains(KEY_CONTEXT)) {
        cx.stop_propagation();
        search.update(cx, |search, cx| search.focus(window, cx));
        return;
    }
    // Cmd+Enter (Ctrl+Enter on Windows) opens the inline shortcut recorder on
    // rebindable action rows, only while the command palette is open.
    if crate::ui::search::is_rebind_gesture(ks)
        && search.update(cx, |search, cx| search.start_rebind_selected(window, cx))
    {
        cx.stop_propagation();
        return;
    }
    if edits_text(ks, cx) {
        return;
    }
    if lyrel_ui_base::config::picker_ctrl_jk_step(ks, search.read(cx).is_composing(cx), cx)
        .is_some()
    {
        return;
    }
    let (bindings, _) = cx
        .key_bindings()
        .borrow()
        .bindings_for_input(std::slice::from_ref(ks), &ev.context_stack);
    // The palette's own chords: Go to File's, and Go to Symbol's while it shows.
    let tab = search.read(cx).tab();
    let owned = |b: &KeyBinding| {
        b.action().partial_eq(&QuickOpenFile)
            || (tab == SearchTab::Symbols && b.action().partial_eq(&EditorGoToSymbol))
    };
    if bindings.first().is_some_and(owned) {
        return;
    }
    // A binding with no context is the workspace's (split, close tab, …).
    let workspace = bindings.iter().any(|b| {
        b.predicate().is_none()
            && ![&Quit as &dyn Action, &HideApp, &MinimizeWindow]
                .iter()
                .any(|keep| b.action().partial_eq(*keep))
    });
    if workspace {
        cx.stop_propagation();
    }
}

/// Settings has a window of its own: the palette opens over the workspace
/// that owns it, brought forward.
fn from_settings(settings: &Entity<SettingsWindow>, ks: &Keystroke, cx: &mut App) {
    if settings.read(cx).recording_shortcut() || !is_palette_chord(ks, cx) {
        return;
    }
    let owner = settings.read(cx).owner();
    cx.stop_propagation();
    cx.defer(move |cx| {
        let _ = owner.update(cx, |_, window, cx| {
            window.activate_window();
            if let Some(root) = window.root::<gpui_kit::component::Root>().flatten()
                && let Ok(app) = root.read(cx).view().clone().downcast::<LyrelApp>()
            {
                app.update(cx, |app, cx| {
                    if !app.search.is_open() {
                        app.toggle_search(window, cx);
                    }
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use gpui_kit::{Focusable as _, TestAppContext, VisualTestContext};

    use super::*;
    use crate::daemon::protocol::ClientMsg;
    use crate::daemon::transport::Stream;
    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::keymap::effective_key;
    use crate::ui::settings::test_window::open;
    use lyrel_core::core::config::RightPanelTab;

    fn key(action: &str, vcx: &mut VisualTestContext) -> String {
        vcx.update(|_, cx| effective_key(action, cx))
            .unwrap_or_else(|| panic!("{action} is bound"))
    }

    fn showing(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) -> Option<SearchTab> {
        app.read_with(vcx, |app, cx| app.search.view().map(|s| s.read(cx).tab()))
    }

    /// The first thing the pane sent its daemon, if it sent anything.
    fn pane_input(daemon: &mut Stream) -> Option<Vec<u8>> {
        daemon
            .set_read_timeout(Some(std::time::Duration::from_millis(250)))
            .unwrap();
        loop {
            match ClientMsg::read(daemon) {
                Ok(ClientMsg::Input(bytes)) => return Some(bytes),
                Ok(_) => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return None;
                }
                Err(e) => panic!("pane socket failed: {e}"),
            }
        }
    }

    #[gpui_kit::test]
    fn the_chord_opens_the_palette_from_the_side_panel_and_settings(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update(&mut vcx, |app, cx| {
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::Files;
            cx.notify();
        });
        vcx.run_until_parked();
        let chord = key("TogglePalette", &mut vcx);
        for place in ["side panel", "settings"] {
            let input = if place == "settings" {
                let settings = open(&app, &mut vcx);
                vcx.run_until_parked();
                settings.read_with(&vcx, |settings, _| {
                    settings
                        .active_settings()
                        .unwrap()
                        .navigation
                        .search()
                        .clone()
                })
            } else {
                app.read_with(&vcx, |app, _| app.file_search.clone())
            };
            input.update_in(&mut vcx, |input, window, cx| input.focus(window, cx));
            vcx.run_until_parked();
            let focused = input.read_with(&vcx, |input, cx| input.focus_handle(cx));
            assert!(
                vcx.update(|window, _| focused.is_focused(window)),
                "the {place} field has focus"
            );
            vcx.simulate_keystrokes(&chord);
            vcx.run_until_parked();
            assert_eq!(
                showing(&app, &mut vcx),
                Some(SearchTab::All),
                "{chord} from the {place}"
            );
            vcx.simulate_keystrokes(&chord);
            vcx.run_until_parked();
            assert_eq!(showing(&app, &mut vcx), None, "{chord} again closes it");
        }
    }

    #[gpui_kit::test]
    fn keys_while_the_palette_is_open_do_not_reach_the_workspace(cx: &mut TestAppContext) {
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        let daemon = &mut streams[0];
        // Typed at the pane, a key reaches its shell.
        app.update_in(&mut vcx, |app, window, cx| app.focus_active(window, cx));
        vcx.run_until_parked();
        vcx.simulate_keystrokes("q");
        vcx.run_until_parked();
        assert_eq!(pane_input(daemon).as_deref(), Some(&b"q"[..]));

        let palette = key("TogglePalette", &mut vcx);
        vcx.simulate_keystrokes(&palette);
        vcx.run_until_parked();
        // A workspace chord the query field does not handle stays in the palette.
        let second_tab = key("ActivateTab2", &mut vcx);
        vcx.simulate_keystrokes(&second_tab);
        vcx.run_until_parked();
        assert_eq!(
            app.read_with(&vcx, |app, _| app.tabs.active_index()),
            0,
            "no tab switch"
        );
        // Nor one on a shifted editing letter (⌘⇧A is New Agent Tab on macOS):
        // only the unshifted chords, and redo, are the field's.
        vcx.update(|_, cx| {
            cx.bind_keys([KeyBinding::load(
                "secondary-shift-a",
                Box::new(lyrel_ui_base::actions::ActivateTab2),
                None,
                false,
                None,
                cx,
            )
            .expect("the test shortcut is valid")])
        });
        vcx.simulate_keystrokes("secondary-shift-a");
        vcx.run_until_parked();
        assert_eq!(
            app.read_with(&vcx, |app, _| app.tabs.active_index()),
            0,
            "no tab switch"
        );
        // Focus pulled back onto the pane: the palette takes it back, and the key.
        app.update_in(&mut vcx, |app, window, cx| app.focus_active(window, cx));
        vcx.run_until_parked();
        vcx.simulate_keystrokes("x");
        vcx.run_until_parked();
        assert_eq!(showing(&app, &mut vcx), Some(SearchTab::All));
        assert_eq!(pane_input(daemon), None, "nothing reached the pane");
    }

    #[gpui_kit::test]
    fn ctrl_jk_navigation_in_search_everywhere_is_opt_in_live_and_ime_safe(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::EntityInputHandler as _;
        use lyrel_ui_base::config::Config;

        lyrel_ui_base::config::pin_test_config_dir();
        let _lock = Config::lock_config_file();
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);

        let palette = key("TogglePalette", &mut vcx);
        vcx.simulate_keystrokes(&palette);
        vcx.run_until_parked();

        let selected = |app: &Entity<LyrelApp>, vcx: &mut VisualTestContext| {
            app.read_with(vcx, |app, cx| {
                app.search
                    .view()
                    .and_then(|view| view.read(cx).selected_index_for_test(cx))
            })
        };

        let initial = selected(&app, &mut vcx).expect("palette starts with a selected row");

        // Default OFF: Ctrl+J and Ctrl+K do not move selection.
        assert!(!vcx.update(|_, cx| cx.global::<Config>().picker_ctrl_jk_navigation));
        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        assert_eq!(
            selected(&app, &mut vcx),
            Some(initial),
            "Ctrl+J must not navigate when setting is disabled"
        );
        vcx.simulate_keystrokes("ctrl-k");
        vcx.run_until_parked();
        assert_eq!(
            selected(&app, &mut vcx),
            Some(initial),
            "Ctrl+K must not navigate when setting is disabled"
        );

        // Toggling ON via SettingsWindow takes effect immediately.
        let settings = open(&app, &mut vcx);
        settings.update(&mut vcx, |s, cx| {
            s.set_picker_ctrl_jk_navigation(true, cx);
        });
        vcx.run_until_parked();
        assert!(vcx.update(|_, cx| cx.global::<Config>().picker_ctrl_jk_navigation));

        // Return focus to Search Everywhere and navigate with Ctrl+J / Ctrl+K.
        app.update_in(&mut vcx, |app, window, cx| {
            if let Some(view) = app.search.view() {
                view.update(cx, |view, cx| view.focus(window, cx));
            }
        });
        vcx.run_until_parked();

        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        let moved_down = selected(&app, &mut vcx).expect("selection after Ctrl+J");
        assert_ne!(
            moved_down, initial,
            "Ctrl+J moves selection down when enabled"
        );

        vcx.simulate_keystrokes("ctrl-k");
        vcx.run_until_parked();
        assert_eq!(
            selected(&app, &mut vcx),
            Some(initial),
            "Ctrl+K moves selection back up when enabled"
        );

        // Active IME composition: Ctrl+J / Ctrl+K must NOT move selection or cancel composition.
        let query_input = app.read_with(&vcx, |app, cx| {
            app.search
                .view()
                .expect("palette open")
                .read(cx)
                .query_input_for_test()
                .clone()
        });
        query_input.update_in(&mut vcx, |input, window, cx| {
            input.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
        });
        vcx.run_until_parked();
        assert!(query_input.read_with(&vcx, |input, _| input.is_composing()));
        let before_ime_key = selected(&app, &mut vcx);

        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        assert_eq!(
            selected(&app, &mut vcx),
            before_ime_key,
            "Ctrl+J must not move selection while IME composition is active"
        );
        assert!(
            query_input.read_with(&vcx, |input, _| input.is_composing()),
            "IME composition must remain intact"
        );

        // End composition and clear query so multiple rows are available again.
        query_input.update_in(&mut vcx, |input, window, cx| {
            input.unmark_text(window, cx);
            input.set_value("", window, cx);
        });
        vcx.run_until_parked();
        let after_clear = selected(&app, &mut vcx).expect("selection after clearing query");

        // Toggling OFF takes effect immediately.
        settings.update(&mut vcx, |s, cx| {
            s.set_picker_ctrl_jk_navigation(false, cx);
        });
        vcx.run_until_parked();
        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        assert_eq!(
            selected(&app, &mut vcx),
            Some(after_clear),
            "Ctrl+J stops navigating immediately after toggling OFF"
        );

        // Re-enable ON, close settings and palette, focus terminal: Ctrl+J and Ctrl+K reach the PTY untouched.
        settings.update_in(&mut vcx, |s, window, cx| {
            s.set_picker_ctrl_jk_navigation(true, cx);
            s.close_settings(window, cx);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, window, cx| {
            if app.search.is_open() {
                app.toggle_search(window, cx);
            }
            app.focus_active(window, cx);
        });
        vcx.run_until_parked();

        let daemon = &mut streams[0];
        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        assert!(
            pane_input(daemon).is_some(),
            "Ctrl+J must still reach terminal PTY when terminal has focus"
        );
        vcx.simulate_keystrokes("ctrl-k");
        vcx.run_until_parked();
        assert!(
            pane_input(daemon).is_some(),
            "Ctrl+K must still reach terminal PTY when terminal has focus"
        );
    }
}
