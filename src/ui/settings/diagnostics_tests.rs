use super::sections::about::DiagnosticCopyKind;
use super::ssh::SshAgentViewState;
use super::test_window::{harness_standalone, record_events};
use super::{SettingsEvent, SettingsSection};
use crate::core::ssh_profile::SshProfile;
use gpui_kit::TestAppContext;
use lyrel_ui_base::config::Config;

#[gpui_kit::test]
fn about_diagnostics_preview_redacts_secrets_and_copies_on_confirm(cx: &mut TestAppContext) {
    let _guard = Config::lock_config_file();
    let (view, _store, mut vcx) = harness_standalone(cx);
    let (events, _sub) = record_events(&view, cx);

    vcx.update(|_, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.http_proxy = Some("http://alice:supersecretpass@127.0.0.1:7890".to_string());
        cfg.shell = Some(lyrel_core::core::config::ShellConfig {
            program: "bash".to_string(),
            args: vec![
                "--api-key=sk-1234567890abcdef1234567890".to_string(),
                "--login".to_string(),
            ],
        });
    });

    view.update_in(&mut vcx, |view, window, cx| {
        view.select_settings_section(SettingsSection::About, cx);
        view.open_diagnostic_preview(DiagnosticCopyKind::Version, window, cx);
    });
    vcx.run_until_parked();

    let version_preview = view.read_with(&vcx, |view, _| {
        view.active_settings()
            .and_then(|s| s.diagnostic_preview.clone())
            .expect("version info preview must be open before copy")
    });
    assert_eq!(version_preview.0, DiagnosticCopyKind::Version);
    assert!(
        version_preview.1.contains(env!("CARGO_PKG_VERSION")),
        "{}",
        version_preview.1
    );
    assert!(
        version_preview.1.contains("Client Protocol:"),
        "{}",
        version_preview.1
    );

    let copied_version = view.update_in(&mut vcx, |view, window, cx| {
        view.confirm_diagnostic_copy(window, cx)
    });
    assert_eq!(copied_version.as_deref(), Some(version_preview.1.as_str()));
    let clipboard_text = vcx.update(|_, cx| {
        cx.read_from_clipboard()
            .and_then(|item| item.text().map(|s| s.to_string()))
    });
    assert_eq!(clipboard_text.as_deref(), Some(version_preview.1.as_str()));

    // Now open Debug Info preview and verify sensitive values are redacted.
    view.update_in(&mut vcx, |view, window, cx| {
        view.open_diagnostic_preview(DiagnosticCopyKind::Debug, window, cx);
    });
    vcx.run_until_parked();

    let debug_preview = view.read_with(&vcx, |view, _| {
        view.active_settings()
            .and_then(|s| s.diagnostic_preview.clone())
            .expect("debug info preview must be open before copy")
    });
    assert_eq!(debug_preview.0, DiagnosticCopyKind::Debug);
    assert!(
        !debug_preview.1.contains("supersecretpass"),
        "proxy password must be redacted: {}",
        debug_preview.1
    );
    assert!(
        !debug_preview.1.contains("sk-1234567890abcdef"),
        "API key argument must be redacted: {}",
        debug_preview.1
    );
    assert!(
        debug_preview.1.contains("http://[REDACTED]@127.0.0.1:7890"),
        "{}",
        debug_preview.1
    );
    assert!(
        debug_preview.1.contains("--login"),
        "non-sensitive arguments remain visible: {}",
        debug_preview.1
    );

    // Confirm copy writes the exact redacted debug text to clipboard.
    let copied_debug = view.update_in(&mut vcx, |view, window, cx| {
        view.confirm_diagnostic_copy(window, cx)
    });
    assert_eq!(copied_debug.as_deref(), Some(debug_preview.1.as_str()));

    // Server restart entry emits RestartDaemon.
    view.update_in(&mut vcx, |view, window, cx| {
        view.restart_daemon(window, cx);
    });
    vcx.run_until_parked();
    assert!(
        events
            .borrow()
            .iter()
            .any(|ev| matches!(ev, SettingsEvent::RestartDaemon)),
        "restart_daemon must emit SettingsEvent::RestartDaemon"
    );
}

#[gpui_kit::test]
fn ssh_agent_status_is_authorized_independently_from_agent_forwarding(cx: &mut TestAppContext) {
    let _guard = Config::lock_config_file();
    let (view, _store, mut vcx) = harness_standalone(cx);

    let mut profile = SshProfile::new("prod-box");
    profile.host = "prod.example.com".to_string();
    profile.user = "dev".to_string();
    profile.agent_forward = false;
    let profile_id = profile.id;

    vcx.update(|_, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.ssh_profiles.push(profile);
        cfg.ssh_agent_status_authorized = false;
    });

    view.update_in(&mut vcx, |view, _, cx| {
        view.select_settings_section(SettingsSection::Ssh, cx);
    });
    vcx.run_until_parked();

    // Unauthorized by default: must stay Idle and never probe.
    let initial_state = view.read_with(&vcx, |view, _| {
        view.active_settings()
            .expect("settings open")
            .ssh
            .agent_status
            .clone()
    });
    assert_eq!(initial_state, SshAgentViewState::Idle);

    // Authorizing local SSH Agent status inspection triggers live probe,
    // without touching per-host ForwardAgent.
    view.update_in(&mut vcx, |view, _, cx| {
        view.set_ssh_agent_status_authorized(true, cx);
    });
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        vcx.background_executor.run_until_parked();
        let ready = view.read_with(&vcx, |view, _| {
            matches!(
                view.active_settings().map(|s| &s.ssh.agent_status),
                Some(SshAgentViewState::Ready(_))
            )
        });
        if ready || std::time::Instant::now() > until {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let (authorized, forward_flag, status) = view.read_with(&vcx, |view, cx| {
        let cfg = cx.global::<Config>();
        let fwd = cfg
            .ssh_profiles
            .iter()
            .find(|p| p.id == profile_id)
            .expect("profile present")
            .agent_forward;
        (
            cfg.ssh_agent_status_authorized,
            fwd,
            view.active_settings()
                .expect("settings open")
                .ssh
                .agent_status
                .clone(),
        )
    });
    assert!(authorized);
    assert!(
        !forward_flag,
        "authorizing local SSH Agent status must never enable ForwardAgent on remote hosts"
    );
    assert!(
        matches!(status, SshAgentViewState::Ready(_)),
        "expected Ready after live probe, got {status:?}"
    );

    // Revoking authorization clears live state back to Idle.
    view.update_in(&mut vcx, |view, _, cx| {
        view.set_ssh_agent_status_authorized(false, cx);
    });
    vcx.run_until_parked();
    let after_revoke = view.read_with(&vcx, |view, _| {
        view.active_settings()
            .expect("settings open")
            .ssh
            .agent_status
            .clone()
    });
    assert_eq!(after_revoke, SshAgentViewState::Idle);
}
