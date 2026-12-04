// Whole-window GPUI consumer tests for #570: Jump to Previous / Next Prompt
// with reflow-safe OSC 133 mark index.

#[gpui_kit::test]
fn whole_window_prompt_jump_moves_between_prompts_across_daemon_stream_and_reflow(
    cx: &mut TestAppContext,
) {
    use gpui_kit::VisualContext as _;
    use rio_vt::crosswords::pos::{Column, Line};

    lyrel_ui_base::config::pin_test_config_dir();

    let daemon = GraphicsDaemonProcess::start();
    let pane = daemon.spawn();
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let view = program_consumer_attach(&daemon, pane, &app, &mut vcx);

    let viewport_top = |view: &Entity<TerminalView>, cx: &mut TestAppContext| -> String {
        view.read_with(cx, |view, _| {
            let term = view.terminal.term.lock();
            let line = Line(-(term.display_offset() as i32));
            let mut s = String::new();
            for col in 0..term.columns() {
                let c = term.grid[line][Column(col)].c();
                s.push(if c == '\0' { ' ' } else { c });
            }
            s.trim_end().to_string()
        })
    };

    // Emit 4 completed commands with long output lines + 1 live prompt via the
    // real daemon PTY fixture.
    let long_line = "Z".repeat(72);
    let mut payload = Vec::new();
    for p in 1..=4 {
        payload.extend_from_slice(
            format!("\x1b]133;A\x07JUMP-{p}$ \x1b]133;B\x07cmd-{p}\x1b]133;C\x07\r\n").as_bytes(),
        );
        for l in 0..55 {
            payload.extend_from_slice(format!("{long_line}-{p}-{l}\r\n").as_bytes());
        }
        payload.extend_from_slice(b"\x1b]133;D;0\x07");
    }
    payload.extend_from_slice(b"\x1b]133;A\x07JUMP-5$ \x1b]133;B\x07");

    graphics_send_fixture(&view, cx, 570001, &payload);
    graphics_recovery_wait(cx, "pane records all 5 OSC 133 prompt marks", |cx| {
        view.read_with(cx, |view, _| {
            view.terminal.prompt_marks_snapshot().len() == 5
        })
    });
    vcx.run_until_parked();

    // Jump backwards through JUMP-4 .. JUMP-1 via window actions.
    for expected in (1..=4).rev() {
        vcx.dispatch_action(lyrel_ui_base::actions::JumpToPreviousPrompt);
        vcx.run_until_parked();
        let top = viewport_top(&view, cx);
        assert!(
            top.starts_with(&format!("JUMP-{expected}$")),
            "expected JUMP-{expected}$ at viewport top, got {top:?}"
        );
    }

    // Step forward through JUMP-2 .. JUMP-4 and back to the live bottom (JUMP-5).
    for expected in 2..=4 {
        vcx.dispatch_action(lyrel_ui_base::actions::JumpToNextPrompt);
        vcx.run_until_parked();
        let top = viewport_top(&view, cx);
        assert!(
            top.starts_with(&format!("JUMP-{expected}$")),
            "expected JUMP-{expected}$ at viewport top, got {top:?}"
        );
    }
    vcx.dispatch_action(lyrel_ui_base::actions::JumpToNextPrompt);
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.terminal.term.lock().display_offset()),
        0,
        "jumping past the last scrollback prompt returns to live bottom"
    );

    // Narrow the window itself so TerminalView::paint keeps the narrow column
    // count across subsequent repaints and forces real column reflow of the
    // 72-column lines, then verify jumps remain exact.
    cx.simulate_window_resize(
        vcx.window_handle(),
        gpui_kit::size(gpui_kit::px(560.0), gpui_kit::px(360.0)),
    );
    vcx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    graphics_recovery_wait(cx, "daemon confirmed narrow resize", |cx| {
        view.read_with(cx, |view, _| {
            let cols = view.terminal.term.lock().columns();
            cols < 72 && view.terminal.confirmed_size().cols == cols
        })
    });
    vcx.run_until_parked();

    for expected in (1..=4).rev() {
        vcx.dispatch_action(lyrel_ui_base::actions::JumpToPreviousPrompt);
        vcx.run_until_parked();
        let top = viewport_top(&view, cx);
        assert!(
            top.starts_with(&format!("JUMP-{expected}$")),
            "after reflow: expected JUMP-{expected}$ at viewport top, got {top:?}"
        );
    }
}

#[gpui_kit::test]
fn command_palette_and_keymap_expose_prompt_jump_actions(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (_app, vcx) = crate::ui::app::test_window::harness(cx);

    assert_eq!(
        crate::ui::keymap::action_context("JumpToPreviousPrompt"),
        Some("Terminal && !alt_screen")
    );
    assert_eq!(
        crate::ui::keymap::action_context("JumpToNextPrompt"),
        Some("Terminal && !alt_screen")
    );

    lyrel_ui_base::i18n::set_locale("en");
    assert_eq!(t(L10nKey::CmdJumpToPreviousPrompt), "Jump to Previous Prompt");
    assert_eq!(t(L10nKey::CmdJumpToNextPrompt), "Jump to Next Prompt");

    lyrel_ui_base::i18n::set_locale("zh-CN");
    assert_eq!(t(L10nKey::CmdJumpToPreviousPrompt), "跳转到上一个提示符");
    assert_eq!(t(L10nKey::CmdJumpToNextPrompt), "跳转到下一个提示符");

    lyrel_ui_base::i18n::set_locale("en");
    let items = crate::ui::search::Item::actions(crate::ui::search::ChromeState {
        rail_collapsed: false,
        right_panel_visible: false,
        document_filled: false,
        remote_server: None,
    });
    assert!(
        items
            .iter()
            .any(|item| matches!(item.kind, crate::ui::search::CommandKind::JumpToPreviousPrompt)),
        "command palette must list JumpToPreviousPrompt"
    );
    assert!(
        items
            .iter()
            .any(|item| matches!(item.kind, crate::ui::search::CommandKind::JumpToNextPrompt)),
        "command palette must list JumpToNextPrompt"
    );
    let _ = vcx;
}
