use super::*;
use gpui_kit::test::TestWindowExt as _;

const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='24' height='16'>\r\n\t<rect width='12' height='8' fill='red'/>\r\n</svg>\r\n";

#[gpui_kit::test]
fn svg_diff_switches_between_markup_and_the_shared_picture(cx: &mut TestAppContext) {
    let (_temp, root) = empty_repo();
    let path = "asset.svg";
    write_file(&root, path, SVG);
    commit_all(&root, "base");
    write_file(&root, path, &SVG.replace("red", "blue"));

    let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
    open(&app, &mut vcx, &root, Some(path), &[]);
    pump_until(&app, &mut vcx, |app| has_svg(app, path));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("diff-svg-code").visible());
        assert!(window.try_find("diff-picture-before").is_none());
        window.click("diff-svg-visual", cx);
        assert!(window.find("diff-picture-before").visible());
        assert!(window.find("diff-picture-after").visible());
        window.click("diff-picture-difference", cx);
        assert!(window.find("diff-picture-heatmap").visible());
        window.click("diff-svg-code", cx);
        assert!(window.try_find("diff-picture-heatmap").is_none());
        window.click("diff-svg-visual", cx);
        assert!(window.find("diff-picture-heatmap").visible());
        window.click("diff-svg-code", cx);
    });
    assert!(rows(&app, &mut vcx).iter().any(|row| matches!(
        row,
        DiffRow::ContentSplit { .. } | DiffRow::ContentUnified { .. }
    )));
}

#[gpui_kit::test]
fn svg_diff_code_supports_review_navigation_expansion_and_copy(cx: &mut TestAppContext) {
    let (_temp, root) = empty_repo();
    let path = "asset.svg";
    let first = "\t<rect width='12' height='8' fill='red'/>";
    let middle = "\t<!-- unchanged -->\r\n".repeat(12);
    let last = "\t<rect width='4' height='3' fill='green'/>";
    let before = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='24' height='16'>\r\n{first}\r\n{middle}{last}\r\n</svg>\r\n"
    );
    let after = before
        .replace("'red'", "'blue'")
        .replace("'green'", "'gold'");
    write_file(&root, path, &before);
    commit_all(&root, "base");
    write_file(&root, path, &after);

    let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
    open(&app, &mut vcx, &root, Some(path), &[]);
    pump_until(&app, &mut vcx, |app| has_svg(app, path));
    vcx.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
    frame(&app, &mut vcx);
    vcx.update(|window, cx| {
        assert!(window.find("diff-next-change").visible());
        window.click("diff-fold-asset.svg-5", cx);
        assert!(window.try_find("diff-fold-asset.svg-5").is_none());
    });

    vcx.simulate_keystrokes("n n p");
    app.update_in(&mut vcx, |app, _, _| {
        let overlay = app.tabs[app.tabs.active_index()]
            .diff_overlay
            .as_ref()
            .unwrap();
        let first_change = overlay
            .rows
            .iter()
            .find_map(|row| match row {
                DiffRow::ContentSplit {
                    at, new: Some(1), ..
                } => Some(at),
                _ => None,
            })
            .unwrap();
        assert!(
            overlay
                .review
                .arrival()
                .unwrap()
                .matches(first_change, Side::New)
        );
    });

    let start = vcx.debug_bounds("diff-code-Old-1").unwrap().center();
    let end = vcx.debug_bounds("diff-code-Old-14").unwrap().center();
    let modifiers = gpui_kit::Modifiers::none();
    vcx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: start,
        modifiers,
        click_count: 1,
        first_mouse: false,
    });
    frame(&app, &mut vcx);
    vcx.simulate_event(MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        modifiers,
    });
    vcx.simulate_event(gpui_kit::MouseUpEvent {
        button: MouseButton::Left,
        position: end,
        modifiers,
        click_count: 1,
    });
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied, Some(format!("{first}\r\n{middle}{last}")));
}

#[gpui_kit::test]
fn svg_diff_supports_one_side_and_retains_blocked_markup(cx: &mut TestAppContext) {
    let (_temp, root) = empty_repo();
    let path = "asset.svg";
    let blocked = SVG.replace(
        "</svg>",
        "\t<image href='https://images.invalid/pixel.png' width='3' height='3'/>\r\n</svg>",
    );
    write_file(&root, "base.txt", "base");
    commit_all(&root, "base");
    write_file(&root, path, SVG);
    git_ok(&root, &["add", path]);

    let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
    open_source(&app, &mut vcx, &root, DiffSource::Staged, Some(path), &[]);
    pump_until(&app, &mut vcx, |app| has_svg(app, path));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("diff-svg-visual", cx);
        assert!(window.try_find("diff-picture-before").is_none());
        assert!(window.find("diff-picture-after").visible());
        assert!(window.try_find("diff-picture-difference").is_none());
    });

    write_file(&root, path, &blocked);
    open(&app, &mut vcx, &root, Some(path), &[]);
    pump_until(&app, &mut vcx, |app| has_svg(app, path));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("diff-svg-visual", cx);
        assert!(window.find("diff-svg-code").visible());
        assert!(window.try_find("diff-picture-after").is_none());
    });
    assert!(rows(&app, &mut vcx).iter().any(|row| matches!(
        row,
        DiffRow::ContentStatus(L10nKey::DiffSvgExternalReference)
    )));
}

fn has_svg(app: &LyrelApp, path: &str) -> bool {
    app.tabs[app.tabs.active_index()]
        .diff_overlay
        .as_ref()
        .is_some_and(|overlay| matches!(overlay.content.get(path), Some(ContentState::Svg { .. })))
}
