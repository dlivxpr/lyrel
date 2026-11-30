use std::io::{Cursor, Write};

use gpui_kit::test::TestWindowExt as _;
use zip::write::SimpleFileOptions;

use super::*;

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, bytes) in files {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[gpui_kit::test]
fn archive_focused_overlay_selects_code_and_picture_members(cx: &mut TestAppContext) {
    let (_temp, root) = empty_repo();
    let path = "package.docx";
    let before = archive(&[
        ("[Content_Types].xml", b"<Types/>"),
        ("word/code.rs", b"fn f() {\n\tlet a = [1, 2];\n}\n"),
        ("word/graphic.png", &picture_bytes([240, 50, 60, 255])),
        ("word/nested.zip", &archive(&[("leaf.txt", b"old")])),
    ]);
    let after = archive(&[
        ("[Content_Types].xml", b"<Types/>"),
        ("word/code.rs", b"fn f() {\n\tlet a = [1, 2,];\n}\n"),
        ("word/graphic.png", &picture_bytes([20, 210, 20, 255])),
        ("word/nested.zip", &archive(&[("leaf.txt", b"new")])),
    ]);
    std::fs::write(root.join(path), before).unwrap();
    commit_all(&root, "before");
    std::fs::write(root.join(path), after).unwrap();

    let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
    vcx.update(|_, cx| cx.global_mut::<Config>().diff_content_preset = DiffContentPreset::Minimal);
    open(&app, &mut vcx, &root, Some(path), &[]);
    pump_until(&app, &mut vcx, |app| has_container(app, path));
    let _config = Config::lock_config_file();
    vcx.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("diff-container-summary").label(),
            Some(
                t_fmt(
                    L10nKey::DiffArchiveSummary,
                    &[("changed", "3"), ("unchanged", "1")]
                )
                .as_str()
            ),
        );
        assert!(
            window
                .within("diff-container-members")
                .try_find("[Content_Types].xml")
                .is_none()
        );
        window
            .within("diff-container-members")
            .click("word/graphic.png", cx);
        assert!(window.find("diff-picture-before").visible());
        assert!(window.find("diff-picture-after").visible());
        for (mode, surface) in [
            ("diff-picture-difference", "diff-picture-heatmap"),
            ("diff-picture-changed-areas", "diff-picture-region-position"),
            ("diff-picture-blend", "diff-picture-blend-canvas"),
            ("diff-picture-swipe", "diff-picture-swipe-canvas"),
        ] {
            window.click(mode, cx);
            assert!(window.find(surface).visible());
        }
        window
            .within("diff-container-members")
            .click("word/code.rs", cx);
        assert!(window.find("diff-container-code").visible());
        assert!(window.find(("diff-member-code-new", 1usize)).visible());
    });
    assert!(vcx.debug_bounds("diff-member-code-New-1-spans-0").is_some());
    let full = vcx
        .debug_bounds("diff-preset-full")
        .expect("preset switch renders");
    vcx.simulate_click(full.center(), gpui_kit::Modifiers::none());
    frame(&app, &mut vcx);
    assert_eq!(Config::load().diff_content_preset, DiffContentPreset::Full);
    assert!(vcx.debug_bounds("diff-member-code-New-1-spans-1").is_some());
    vcx.update(|window, cx| {
        assert!(window.find(("diff-member-code-new", 0usize)).visible());
        window
            .within("diff-container-members")
            .click("word/nested.zip", cx);
        window.click("diff-container-open-nested", cx);
        assert!(
            window
                .within("diff-container-members")
                .find("leaf.txt")
                .visible()
        );
        assert!(window.find("diff-container-code").visible());
        window.click("diff-container-close-nested", cx);
        assert_eq!(
            window
                .within("diff-container-members")
                .find("word/nested.zip")
                .checked(),
            Some(true)
        );
    });
}

#[gpui_kit::test]
fn archive_svg_member_switches_between_markup_and_visual(cx: &mut TestAppContext) {
    let svg = |color| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='12' height='8'><rect width='12' height='8' fill='{color}'/></svg>"
        )
    };
    let (_temp, root) = empty_repo();
    let path = "assets.zip";
    std::fs::write(
        root.join(path),
        archive(&[("graphic.svg", svg("red").as_bytes())]),
    )
    .unwrap();
    commit_all(&root, "before");
    std::fs::write(
        root.join(path),
        archive(&[("graphic.svg", svg("blue").as_bytes())]),
    )
    .unwrap();

    let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
    open(&app, &mut vcx, &root, Some(path), &[]);
    pump_until(&app, &mut vcx, |app| has_container(app, path));
    let _config = Config::lock_config_file();
    vcx.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .within("diff-container-members")
            .click("graphic.svg", cx);
        // The markup diff is the default member view, with the visual one
        // click away, exactly like a top-level SVG comparison.
        assert!(window.find("diff-container-code").visible());
        assert!(window.find(("diff-member-code-new", 0usize)).visible());
        window.click("diff-member-svg-visual", cx);
        window.render_frame(cx);
        assert!(window.find("diff-picture-before").visible());
        assert!(window.find("diff-picture-after").visible());
        window.click("diff-member-svg-code", cx);
        window.render_frame(cx);
        assert!(window.find(("diff-member-code-new", 0usize)).visible());
    });
}
