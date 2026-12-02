use super::*;
use crate::ui::settings::skills::tests::isolate_native_roots;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{TestAppContext, VisualTestContext};

fn settle_guide(app: &Entity<SettingsWindow>, vcx: &mut VisualTestContext) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        vcx.background_executor.run_until_parked();
        let done = app.update_in(vcx, |app, _, _| {
            app.active_settings().is_some_and(|s| {
                !s.skills.loading && !s.skills.guide.loading && !s.skills.guide.busy
            })
        });
        if done {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "lyrel guide operation did not settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn settings_skills_lyrel_guide_install_switch_agent_and_selective_uninstall(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");

    let (workspace, mut vcx) = crate::ui::app::test_window::harness(cx);
    vcx.simulate_resize(gpui_kit::size(px(1200.), px(800.)));
    let app = crate::ui::settings::test_window::open(&workspace, &mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        isolate_native_roots(&home, cx);
        app.open_settings_section(SettingsSection::Skills, window, cx);
    });
    settle_guide(&app, &mut vcx);

    let expected_shared = home.join(".agents").join("skills").join("lyrel");
    app.update_in(&mut vcx, |app, _, _| {
        let guide = &app.active_settings().unwrap().skills.guide;
        let status = guide.status.as_ref().expect("guide status loaded");
        assert_eq!(status.state, LyrelSkillState::NotInstalled);
        assert_eq!(status.path, expected_shared);
    });

    // Click Install on the default shared location.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("skills-lyrel-guide-card").visible());
        assert!(window.find("skills-lyrel-guide-host").visible());
        assert!(window.find("skills-lyrel-guide-path").visible());
        window.click("skills-lyrel-guide-install", cx);
    });
    settle_guide(&app, &mut vcx);

    assert!(expected_shared.join("SKILL.md").is_file());
    app.update_in(&mut vcx, |app, _, _| {
        let status = app
            .active_settings()
            .unwrap()
            .skills
            .guide
            .status
            .as_ref()
            .unwrap();
        assert_eq!(status.state, LyrelSkillState::Installed);
    });

    // Switch to OMP dedicated skills directory and install an independent copy.
    app.update_in(&mut vcx, |app, _, cx| {
        app.select_lyrel_guide_target(GuideTargetChoice::Agent(HookAgent::OhMyPi), cx);
    });
    settle_guide(&app, &mut vcx);

    let expected_omp = home.join(".omp").join("agent").join("skills").join("lyrel");
    app.update_in(&mut vcx, |app, _, _| {
        let status = app
            .active_settings()
            .unwrap()
            .skills
            .guide
            .status
            .as_ref()
            .unwrap();
        assert_eq!(status.state, LyrelSkillState::NotInstalled);
        assert_eq!(status.path, expected_omp);
    });

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("skills-lyrel-guide-install", cx);
    });
    settle_guide(&app, &mut vcx);
    assert!(expected_omp.join("SKILL.md").is_file());

    // Uninstall ONLY the OMP copy; default shared copy must remain intact.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("skills-lyrel-guide-uninstall", cx);
    });
    settle_guide(&app, &mut vcx);
    assert!(!expected_omp.exists());
    assert!(expected_shared.join("SKILL.md").is_file());

    app.update_in(&mut vcx, |app, _, cx| {
        app.select_lyrel_guide_target(GuideTargetChoice::Shared, cx);
    });
    settle_guide(&app, &mut vcx);
    app.update_in(&mut vcx, |app, _, _| {
        let status = app
            .active_settings()
            .unwrap()
            .skills
            .guide
            .status
            .as_ref()
            .unwrap();
        assert_eq!(status.state, LyrelSkillState::Installed);
    });
}

#[gpui_kit::test]
fn settings_skills_lyrel_guide_protects_foreign_and_separates_user_modifications(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");

    // Pre-existing unmanaged foreign skill at ~/.agents/skills/lyrel.
    let foreign_dir = home.join(".agents").join("skills").join("lyrel");
    std::fs::create_dir_all(&foreign_dir).unwrap();
    std::fs::write(foreign_dir.join("SKILL.md"), "# Foreign lyrel\n").unwrap();

    let (workspace, mut vcx) = crate::ui::app::test_window::harness(cx);
    vcx.simulate_resize(gpui_kit::size(px(1200.), px(800.)));
    let app = crate::ui::settings::test_window::open(&workspace, &mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        isolate_native_roots(&home, cx);
        app.open_settings_section(SettingsSection::Skills, window, cx);
    });
    settle_guide(&app, &mut vcx);

    app.update_in(&mut vcx, |app, _, _| {
        let status = app
            .active_settings()
            .unwrap()
            .skills
            .guide
            .status
            .as_ref()
            .unwrap();
        assert_eq!(status.state, LyrelSkillState::Foreign);
    });

    // Foreign files remain protected.
    assert_eq!(
        std::fs::read_to_string(foreign_dir.join("SKILL.md")).unwrap(),
        "# Foreign lyrel\n"
    );

    // Install into Pi dedicated dir, modify SKILL.md, then uninstall via UI.
    app.update_in(&mut vcx, |app, _, cx| {
        app.select_lyrel_guide_target(GuideTargetChoice::Agent(HookAgent::Pi), cx);
    });
    settle_guide(&app, &mut vcx);

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("skills-lyrel-guide-install", cx);
    });
    settle_guide(&app, &mut vcx);

    let pi_dir = home.join(".pi").join("agent").join("skills").join("lyrel");
    std::fs::write(pi_dir.join("SKILL.md"), "# User customized Pi guide\n").unwrap();

    app.update_in(&mut vcx, |app, _, cx| {
        app.refresh_lyrel_guide(cx);
    });
    settle_guide(&app, &mut vcx);

    app.update_in(&mut vcx, |app, _, _| {
        let status = app
            .active_settings()
            .unwrap()
            .skills
            .guide
            .status
            .as_ref()
            .unwrap();
        assert_eq!(status.state, LyrelSkillState::Modified);
    });

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("skills-lyrel-guide-uninstall", cx);
    });
    settle_guide(&app, &mut vcx);

    // Managed files removed, user-modified SKILL.md preserved, notice shown.
    assert!(!pi_dir.join("references/commands.md").exists());
    assert!(!pi_dir.join(lyrel_skill::MANIFEST_FILE).exists());
    assert_eq!(
        std::fs::read_to_string(pi_dir.join("SKILL.md")).unwrap(),
        "# User customized Pi guide\n"
    );
    app.update_in(&mut vcx, |app, _, _| {
        let notice = app
            .active_settings()
            .unwrap()
            .skills
            .guide
            .notice
            .as_deref()
            .unwrap_or("");
        assert!(
            notice.contains("SKILL.md"),
            "expected preserved notice: {notice}"
        );
    });
}

#[gpui_kit::test]
fn settings_skills_lyrel_guide_explicit_project_opt_in(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).unwrap();

    let (workspace, mut vcx) = crate::ui::app::test_window::harness(cx);
    vcx.simulate_resize(gpui_kit::size(px(1200.), px(800.)));
    let app = crate::ui::settings::test_window::open(&workspace, &mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        isolate_native_roots(&home, cx);
        app.open_settings_section(SettingsSection::Skills, window, cx);
        app.select_lyrel_guide_target(GuideTargetChoice::Project, cx);
    });
    settle_guide(&app, &mut vcx);

    // Without a project applied, notice explains project path is required.
    app.update_in(&mut vcx, |app, _, _| {
        let guide = &app.active_settings().unwrap().skills.guide;
        assert!(guide.status.is_none());
        assert!(guide.notice.is_some());
    });

    // Apply explicit project path and install.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("skills-project-input", cx);
        window.input(project.to_string_lossy().as_ref(), cx);
        window.click("skills-apply-project", cx);
    });
    settle_guide(&app, &mut vcx);

    let expected_project = project.join(".agents").join("skills").join("lyrel");
    app.update_in(&mut vcx, |app, _, _| {
        let status = app
            .active_settings()
            .unwrap()
            .skills
            .guide
            .status
            .as_ref()
            .unwrap();
        assert_eq!(status.state, LyrelSkillState::NotInstalled);
        assert_eq!(status.path, expected_project);
    });

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("skills-lyrel-guide-install", cx);
    });
    settle_guide(&app, &mut vcx);
    assert!(expected_project.join("SKILL.md").is_file());
    assert!(!home.join(".agents/skills/lyrel").exists());
}
