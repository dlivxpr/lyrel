// Whole-window GPUI consumer tests for #565: opt-in terminal presentation options.

fn presentation_wait_for_cell(
    view: &Entity<TerminalView>,
    cx: &mut TestAppContext,
    vcx: &mut gpui_kit::VisualTestContext,
    expected: char,
) {
    use gpui_kit::test::TestWindowExt as _;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.render_frame(cx));
        let ready = view.read_with(cx, |view, _| {
            view.cell_geom.is_some()
                && view
                    .grid_buf
                    .iter()
                    .any(|cell| cell.c == expected)
        });
        if ready {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for rendered cell '{expected}'"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn force_theme_palette_option_maps_hardcoded_text_colors_and_shows_settings_preview(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use rio_vt::config::colors::ColorRgb;

    let daemon = GraphicsDaemonProcess::start();
    let pane = daemon.spawn();
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let view = program_consumer_attach(&daemon, pane, &app, &mut vcx);

    // Emit a cell with hardcoded truecolor red foreground and truecolor blue background.
    graphics_send_fixture(&view, cx, 565001, b"\x1b[2J\x1b[H\x1b[38;2;255;20;20;48;2;10;20;240mQ");
    presentation_wait_for_cell(&view, cx, &mut vcx, 'Q');

    // Default OFF: exact truecolor is preserved for both foreground and background.
    let (fg_off, bg_off) = view.read_with(cx, |view, _| {
        let cell = view.grid_buf.iter().find(|c| c.c == 'Q').expect("Q cell");
        (
            crate::legacy_terminal::palette::hsla_to_rgb(cell.fg),
            crate::legacy_terminal::palette::hsla_to_rgb(cell.bg),
        )
    });
    assert_eq!(fg_off, ColorRgb { r: 255, g: 20, b: 20 });
    assert_eq!(bg_off, ColorRgb { r: 10, g: 20, b: 240 });

    // Enable Force theme palette for text and repaint.
    vcx.update(|window, cx| {
        cx.global_mut::<Config>().terminal_force_theme_palette = true;
        window.render_frame(cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.render_frame(cx));

    let (fg_on, bg_on, theme_palette, theme_fg) = vcx.update(|_, cx| {
        let cell = view
            .read(cx)
            .grid_buf
            .iter()
            .find(|c| c.c == 'Q')
            .expect("Q cell")
            .clone();
        let palette = crate::legacy_terminal::palette::effective(
            &view.read(cx).terminal.palette,
            cx.try_global::<crate::legacy_terminal::palette::ActivePalette>(),
            &Default::default(),
        );
        let default_fg = crate::legacy_terminal::palette::hsla_to_rgb(cx.theme().foreground);
        (
            crate::legacy_terminal::palette::hsla_to_rgb(cell.fg),
            crate::legacy_terminal::palette::hsla_to_rgb(cell.bg),
            palette,
            default_fg,
        )
    });
    assert_ne!(
        fg_on,
        ColorRgb { r: 255, g: 20, b: 20 },
        "hardcoded truecolor text must remap when force theme palette is enabled"
    );
    assert!(
        fg_on == theme_fg || theme_palette[..16].contains(&fg_on),
        "remapped foreground {fg_on:?} must come from active theme palette"
    );
    assert_eq!(
        bg_on,
        ColorRgb { r: 10, g: 20, b: 240 },
        "cell background must remain unaffected"
    );

    // Settings preview is present in the Appearance page.
    let (settings, _creds, mut svcx) = crate::ui::settings::test_window::harness_standalone(cx);
    svcx.update(|window, cx| {
        settings.update(cx, |win, cx| {
            win.select_settings_section(crate::ui::settings::SettingsSection::Appearance, cx);
        });
        window.render_frame(cx);
        assert!(
            window.try_find("force-theme-palette-preview").is_some(),
            "Appearance settings must render the text palette preview"
        );
    });
}

#[gpui_kit::test]
fn force_cursor_style_option_ignores_application_decscusr_escape_sequences(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::config::{CursorStyle, PromptCursorStyle};

    let daemon = GraphicsDaemonProcess::start();
    let pane = daemon.spawn();
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    vcx.update(|_, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.cursor_style = CursorStyle::Bar;
        cfg.prompt_cursor_style = PromptCursorStyle::Follow;
        cfg.terminal_force_cursor_style = false;
    });
    let view = program_consumer_attach(&daemon, pane, &app, &mut vcx);

    // Application requests Underline cursor via DECSCUSR (\x1b[4 q).
    graphics_send_fixture(&view, cx, 565002, b"\x1b[4 qZ");
    presentation_wait_for_cell(&view, cx, &mut vcx, 'Z');

    // Default OFF: application DECSCUSR wins.
    let style_off = view.read_with(cx, |view, _| {
        view.grid_snap
            .as_ref()
            .and_then(|snap| snap.painted_cursor())
            .map(|(_, _, style)| style)
    });
    assert_eq!(
        style_off,
        Some(CursorStyle::Underline),
        "default OFF must honor application DECSCUSR cursor shape"
    );

    // Enable Force cursor style: configured Bar overrides DECSCUSR Underline.
    vcx.update(|window, cx| {
        cx.global_mut::<Config>().terminal_force_cursor_style = true;
        window.render_frame(cx);
    });
    let style_on = view.read_with(cx, |view, _| {
        view.grid_snap
            .as_ref()
            .and_then(|snap| snap.painted_cursor())
            .map(|(_, _, style)| style)
    });
    assert_eq!(
        style_on,
        Some(CursorStyle::Bar),
        "force cursor style ON must ignore DECSCUSR and use configured cursor_style"
    );

    // Turning it back OFF restores application DECSCUSR immediately.
    vcx.update(|window, cx| {
        cx.global_mut::<Config>().terminal_force_cursor_style = false;
        window.render_frame(cx);
    });
    let style_restored = view.read_with(cx, |view, _| {
        view.grid_snap
            .as_ref()
            .and_then(|snap| snap.painted_cursor())
            .map(|(_, _, style)| style)
    });
    assert_eq!(style_restored, Some(CursorStyle::Underline));
}

#[gpui_kit::test]
fn terminal_anchor_option_shifts_short_output_between_top_and_bottom(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::config::TerminalAnchor;

    let daemon = GraphicsDaemonProcess::start();
    let pane = daemon.spawn();
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let view = program_consumer_attach(&daemon, pane, &app, &mut vcx);

    // Clear screen and write a single short line at row 0.
    graphics_send_fixture(&view, cx, 565003, b"\x1b[2J\x1b[Hshort");
    presentation_wait_for_cell(&view, cx, &mut vcx, 's');

    // Default Top anchoring.
    let top_geom = view
        .read_with(cx, |view, _| view.cell_geom)
        .expect("cell_geom painted");
    assert!(
        top_geom.rows >= 5,
        "viewport should have multiple rows to observe anchoring"
    );

    // Switch to Bottom anchoring and repaint.
    vcx.update(|window, cx| {
        cx.global_mut::<Config>().terminal_anchor = TerminalAnchor::Bottom;
        window.render_frame(cx);
    });
    let bottom_geom = view
        .read_with(cx, |view, _| view.cell_geom)
        .expect("cell_geom painted");
    assert!(
        bottom_geom.origin.y > top_geom.origin.y + top_geom.line_height,
        "bottom anchor ({:?}) must shift short output down from top anchor ({:?})",
        bottom_geom.origin.y,
        top_geom.origin.y,
    );

    // Switch back to Top anchoring: origin returns to top.
    vcx.update(|window, cx| {
        cx.global_mut::<Config>().terminal_anchor = TerminalAnchor::Top;
        window.render_frame(cx);
    });
    let restored_geom = view
        .read_with(cx, |view, _| view.cell_geom)
        .expect("cell_geom painted");
    assert_eq!(restored_geom.origin.y, top_geom.origin.y);
}

#[gpui_kit::test]
fn active_pane_edge_highlight_renders_configurable_border_on_focused_pane_only(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;

    let (app, mut vcx, _stream1) = crate::ui::app::test_window::harness_with_pane(cx);
    let pane1_id = app.read_with(&vcx, |app, _| app.tabs[0].pane.leaves()[0].entity_id());
    vcx.update(|window, cx| {
        let first = app.read(cx).tabs[0].pane.terminals()[0].clone();
        let focus = first.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
    });

    // Default OFF: no highlight overlay is rendered.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(("active-pane-edge-highlight", pane1_id))
                .is_none(),
            "edge highlight must be off by default"
        );
        assert!(
            crate::ui::pane::resolve_active_pane_edge_highlight(cx.global::<Config>(), cx.theme())
                .is_none()
        );
    });

    // Enable with custom color and opacity.
    vcx.update(|window, cx| {
        {
            let cfg = cx.global_mut::<Config>();
            cfg.active_pane_edge_highlight = true;
            cfg.active_pane_edge_color = Some("#ff5500".to_string());
            cfg.active_pane_edge_opacity = 0.6;
        }
        let resolved = crate::ui::pane::resolve_active_pane_edge_highlight(
            cx.global::<Config>(),
            cx.theme(),
        )
        .expect("enabled");
        let rgba = Rgba::from(resolved);
        assert!((rgba.r - 1.0).abs() < 1e-2);
        assert!((rgba.g - (0x55 as f32 / 255.0)).abs() < 1e-2);
        assert!(rgba.b.abs() < 1e-2);
        assert!((resolved.a - 0.6).abs() < 1e-3);
        window.render_frame(cx);
        assert!(
            window
                .try_find(("active-pane-edge-highlight", pane1_id))
                .is_some(),
            "focused pane must show edge highlight when enabled"
        );
    });

    // Split to create a second pane and focus it: only the newly focused pane shows the border.
    let _stream2 = vcx.update(|window, cx| {
        let (second, stream2) = crate::legacy_terminal::view::quiet_test_pane(2, window, cx);
        let second_id = second.entity_id();
        app.update(cx, |app, cx| {
            let split = app.tabs[0].pane.split_leaf(
                pane1_id,
                gpui_kit::Axis::Horizontal,
                false,
                crate::ui::pane::PaneSlot::Ready(second.clone()),
            );
            assert!(split);
            let focus = second.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window
                .try_find(("active-pane-edge-highlight", second_id))
                .is_some(),
            "newly focused pane must show edge highlight"
        );
        assert!(
            window
                .try_find(("active-pane-edge-highlight", pane1_id))
                .is_none(),
            "unfocused pane must not show edge highlight"
        );
        stream2
    });
}

#[gpui_kit::test]
fn settings_appearance_exposes_all_four_terminal_presentation_options_and_resets(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::config::TerminalAnchor;

    let _cfg_guard = Config::lock_config_file();
    let _dir = lyrel_ui_base::config::pin_test_config_dir();

    let (settings, _creds, mut vcx) = crate::ui::settings::test_window::harness_standalone(cx);
    vcx.update(|window, cx| {
        settings.update(cx, |win, cx| {
            win.select_settings_section(crate::ui::settings::SettingsSection::Appearance, cx);
            win.set_terminal_force_theme_palette(true, cx);
            win.set_terminal_force_cursor_style(true, cx);
            win.set_terminal_anchor(TerminalAnchor::Bottom, cx);
            win.set_active_pane_edge_highlight(true, cx);
            win.set_active_pane_edge_color(Some("#33aa66".to_string()), cx);
            win.set_active_pane_edge_opacity(0.5, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("force-theme-palette-preview").is_some());
        assert!(window.try_find("terminal-anchor-preview").is_some());
        assert!(window.try_find("active-pane-edge-preview").is_some());

        let cfg = cx.global::<Config>();
        assert!(cfg.terminal_force_theme_palette);
        assert!(cfg.terminal_force_cursor_style);
        assert_eq!(cfg.terminal_anchor, TerminalAnchor::Bottom);
        assert!(cfg.active_pane_edge_highlight);
        assert_eq!(cfg.active_pane_edge_color.as_deref(), Some("#33aa66"));
        assert!((cfg.active_pane_edge_opacity - 0.5).abs() < 1e-3);

        // Reset each option back to default.
        settings.update(cx, |win, cx| {
            win.reset_settings_value(L10nKey::SettingsForceThemePalette, window, cx);
            win.reset_settings_value(L10nKey::SettingsForceCursorStyle, window, cx);
            win.reset_settings_value(L10nKey::SettingsTerminalAnchor, window, cx);
            win.reset_settings_value(L10nKey::SettingsActivePaneEdgeHighlight, window, cx);
        });
        let cfg = cx.global::<Config>();
        assert!(!cfg.terminal_force_theme_palette);
        assert!(!cfg.terminal_force_cursor_style);
        assert_eq!(cfg.terminal_anchor, TerminalAnchor::Top);
        assert!(!cfg.active_pane_edge_highlight);
        assert_eq!(cfg.active_pane_edge_color, None);
    });
}
