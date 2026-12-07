use super::*;
use gpui_kit::TestAppContext;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use lyrel_core::core::config::{PaneDensity, PaneHeaderVisibility};
use crate::legacy_terminal::view::{COMPACT_GRID_PAD_X, COMPACT_GRID_PAD_Y, GRID_PAD_X, GRID_PAD_Y};

fn painted_quad_rgb_at(
    sample: gpui_kit::Point<gpui_kit::Pixels>,
    window: &gpui_kit::Window,
) -> Option<(u8, u8, u8)> {
    let scale = window.scale_factor();
    window
        .painted_quads()
        .iter()
        .filter_map(|quad| {
            let bounds = quad.bounds.map(|pixel| px(pixel.0 / scale));
            (bounds.origin.x <= sample.x
                && sample.x < bounds.origin.x + bounds.size.width
                && bounds.origin.y <= sample.y
                && sample.y < bounds.origin.y + bounds.size.height)
                .then(|| quad.background.as_solid())
                .flatten()
                .filter(|color| color.a > 0.)
        })
        .next_back()
        .map(|color| {
            let color = crate::legacy_terminal::palette::hsla_to_rgb(color);
            (color.r, color.g, color.b)
        })
}

#[gpui_kit::test]
fn pane_header_visibility_modes_switch_without_layout_jitter(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    let pane = app.update_in(&mut vcx, |app, _, _| app.tabs[0].pane.first_leaf().unwrap());
    let terminal = pane.terminal().unwrap().clone();
    let id = ("pane-drag-handle", pane.entity_id().as_u64() as usize);

    // Default: ShowOnHover — hidden at rest, visible on hover.
    let (hover_origin, hover_surface_bounds) = vcx.update(|window, cx| {
        assert_eq!(
            cx.global::<Config>().pane_header_visibility,
            PaneHeaderVisibility::ShowOnHover
        );
        window.render_frame(cx);
        assert!(!window.find(id).visible());
        window.pointer_move(window.find(id).bounds().center(), None, cx);
        assert!(window.find(id).visible());
        let origin = terminal.read(cx).cell_geom.expect("hover frame").origin;
        let surface = window.find("terminal-surface").bounds();
        (origin, surface)
    });

    // Move pointer away and switch to Always: visible without hover, identical layout.
    let (always_origin, always_surface_bounds) = vcx.update(|window, cx| {
        window.pointer_move(point(px(10.), px(10.)), None, cx);
        cx.global_mut::<Config>().pane_header_visibility = PaneHeaderVisibility::Always;
        window.render_frame(cx);
        assert!(
            window.find(id).visible(),
            "Always mode keeps pane header visible without hover"
        );
        let origin = terminal.read(cx).cell_geom.expect("always frame").origin;
        let surface = window.find("terminal-surface").bounds();
        (origin, surface)
    });
    assert_eq!(always_origin, hover_origin, "no grid jitter in Always mode");
    assert_eq!(always_surface_bounds, hover_surface_bounds);

    // Switch to Hidden: handle is omitted and hover does not reveal it, identical layout.
    let (hidden_origin, hidden_surface_bounds) = vcx.update(|window, cx| {
        cx.global_mut::<Config>().pane_header_visibility = PaneHeaderVisibility::Hidden;
        window.render_frame(cx);
        assert!(
            window.try_find(id).is_none(),
            "Hidden mode omits the pane header handle"
        );
        let origin = terminal.read(cx).cell_geom.expect("hidden frame").origin;
        let surface = window.find("terminal-surface").bounds();
        (origin, surface)
    });
    assert_eq!(hidden_origin, hover_origin, "no grid jitter in Hidden mode");
    assert_eq!(hidden_surface_bounds, hover_surface_bounds);
}

#[gpui_kit::test]
fn pane_density_switches_between_comfortable_and_compact_without_jitter(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    let pane = app.update_in(&mut vcx, |app, _, _| app.tabs[0].pane.first_leaf().unwrap());
    let terminal = pane.terminal().unwrap().clone();
    let id = ("pane-drag-handle", pane.entity_id().as_u64() as usize);

    let (comfortable_origin, comfortable_handle_h) = vcx.update(|window, cx| {
        cx.global_mut::<Config>().pane_header_visibility = PaneHeaderVisibility::Always;
        cx.global_mut::<Config>().pane_density = PaneDensity::Comfortable;
        window.render_frame(cx);
        let origin = terminal
            .read(cx)
            .cell_geom
            .expect("comfortable frame")
            .origin;
        let handle_h = window.find(id).bounds().size.height;
        (origin, handle_h)
    });

    let (compact_origin, compact_handle_h) = vcx.update(|window, cx| {
        cx.global_mut::<Config>().pane_density = PaneDensity::Compact;
        window.render_frame(cx);
        let origin = terminal.read(cx).cell_geom.expect("compact frame").origin;
        let handle_h = window.find(id).bounds().size.height;
        (origin, handle_h)
    });

    assert_eq!(
        (comfortable_origin.x - compact_origin.x).as_f32(),
        GRID_PAD_X - COMPACT_GRID_PAD_X
    );
    assert_eq!(
        (comfortable_origin.y - compact_origin.y).as_f32(),
        GRID_PAD_Y - COMPACT_GRID_PAD_Y
    );
    assert!(
        compact_handle_h < comfortable_handle_h,
        "Compact density tightens pane header handle height ({compact_handle_h:?} < {comfortable_handle_h:?})"
    );

    // Switching back to Comfortable restores exact original coordinates.
    let (restored_origin, restored_handle_h) = vcx.update(|window, cx| {
        cx.global_mut::<Config>().pane_density = PaneDensity::Comfortable;
        window.render_frame(cx);
        let origin = terminal.read(cx).cell_geom.expect("restored frame").origin;
        let handle_h = window.find(id).bounds().size.height;
        (origin, handle_h)
    });
    assert_eq!(restored_origin, comfortable_origin);
    assert_eq!(restored_handle_h, comfortable_handle_h);
}

#[gpui_kit::test]
fn reveal_pane_header_temporarily_reveals_hidden_header_and_menu(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    let pane = app.update_in(&mut vcx, |app, _, _| app.tabs[0].pane.first_leaf().unwrap());
    let id = ("pane-drag-handle", pane.entity_id().as_u64() as usize);

    // Hide pane headers.
    vcx.update(|window, cx| {
        cx.global_mut::<Config>().pane_header_visibility = PaneHeaderVisibility::Hidden;
        window.focus(&pane.focus_handle(cx), cx);
        window.render_frame(cx);
        assert!(window.try_find(id).is_none());
    });

    // Keyboard command temporarily reveals the pane header and focuses it.
    vcx.dispatch_action(RevealPaneHeader);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let handle = window.find(id);
        assert!(
            handle.visible(),
            "RevealPaneHeader makes hidden header visible"
        );
        assert_eq!(handle.focused(), Some(true));

        // Pressing Enter opens the pane menu so actions are discoverable.
        window.press("enter", cx);
        assert!(
            window.try_find_by_label(t(L10nKey::CmdZoomPane)).is_some(),
            "pane menu actions must be discoverable from the revealed header"
        );

        // Dismissing the menu with Escape hides the header again and restores pane focus.
        window.press("escape", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(id).is_none(),
            "header hides again after menu closes"
        );
        assert!(pane.contains_focused(window, cx));
    });

    // Pressing Escape directly on the revealed header also dismisses it.
    vcx.dispatch_action(RevealPaneHeader);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find(id).visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            window.try_find(id).is_none(),
            "Escape dismisses the temporary reveal"
        );
        assert!(pane.contains_focused(window, cx));
    });

    // Command palette exposes RevealPaneHeader.
    vcx.update(|_, _| {
        let items = crate::ui::search::Item::actions(ChromeState {
            rail_collapsed: false,
            right_panel_visible: false,
            document_filled: false,
            remote_server: None,
        });
        assert!(
            items
                .iter()
                .any(|item| item.kind == crate::ui::search::CommandKind::RevealPaneHeader),
            "command palette must include RevealPaneHeader"
        );
    });
}

#[gpui_kit::test]
fn fill_padding_with_program_colors_fills_pane_padding_and_header(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    let pane = app.update_in(&mut vcx, |app, _, _| app.tabs[0].pane.first_leaf().unwrap());
    let terminal = pane.terminal().unwrap().clone();
    let id = ("pane-drag-handle", pane.entity_id().as_u64() as usize);

    vcx.update(|window, cx| {
        cx.global_mut::<Config>().pane_header_visibility = PaneHeaderVisibility::Always;
        terminal.update(cx, |view, _| {
            view.terminal
                .color_overrides
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .set(
                    lyrel_core::core::pane_colors::DEFAULT_BG,
                    [0x1a, 0x2b, 0x3c],
                );
        });
        window.render_frame(cx);
        let surface = window.find("terminal-surface").bounds();
        let pad_sample = point(surface.origin.x + px(1.), surface.origin.y + px(1.));
        assert_ne!(
            painted_quad_rgb_at(pad_sample, window),
            Some((0x1a, 0x2b, 0x3c)),
            "padding stays default when fill_padding_with_program_colors is off"
        );
    });

    vcx.update(|window, cx| {
        cx.global_mut::<Config>().fill_padding_with_program_colors = true;
        window.render_frame(cx);
        let surface = window.find("terminal-surface").bounds();
        let pad_sample = point(surface.origin.x + px(1.), surface.origin.y + px(1.));
        assert_eq!(
            painted_quad_rgb_at(pad_sample, window),
            Some((0x1a, 0x2b, 0x3c)),
            "pane padding uses the program's active background color"
        );
        let handle_bounds = window.find(id).bounds();
        // Sample inside the header pill away from its center grip dots.
        let handle_sample = point(
            handle_bounds.origin.x + px(3.),
            handle_bounds.origin.y + px(3.),
        );
        assert_eq!(
            painted_quad_rgb_at(handle_sample, window),
            Some((0x1a, 0x2b, 0x3c)),
            "pane header blends with the program's active background color"
        );
    });
}

#[gpui_kit::test]
fn settings_appearance_persists_pane_density_header_visibility_and_program_padding(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    let _lock = Config::lock_config_file();
    let (settings, _creds, mut vcx) = crate::ui::settings::test_window::harness_standalone(cx);

    settings.update_in(&mut vcx, |this, window, cx| {
        this.set_pane_density(PaneDensity::Compact, cx);
        this.set_pane_header_visibility(PaneHeaderVisibility::Hidden, cx);
        this.set_fill_padding_with_program_colors(true, cx);

        let cfg = cx.global::<Config>();
        assert_eq!(cfg.pane_density, PaneDensity::Compact);
        assert_eq!(cfg.pane_header_visibility, PaneHeaderVisibility::Hidden);
        assert!(cfg.fill_padding_with_program_colors);

        // Resetting each setting returns it to its default.
        this.reset_settings_value(L10nKey::SettingsPaneDensity, window, cx);
        this.reset_settings_value(L10nKey::SettingsPaneHeaderVisibility, window, cx);
        this.reset_settings_value(L10nKey::SettingsFillPaddingWithProgramColors, window, cx);

        let cfg = cx.global::<Config>();
        assert_eq!(cfg.pane_density, PaneDensity::Comfortable);
        assert_eq!(
            cfg.pane_header_visibility,
            PaneHeaderVisibility::ShowOnHover
        );
        assert!(!cfg.fill_padding_with_program_colors);
    });
}
