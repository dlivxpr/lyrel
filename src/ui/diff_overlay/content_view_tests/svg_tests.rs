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
