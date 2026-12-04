//! The About page and its maintenance group: version, update channel and
//! housekeeping, below the page header.

use super::kit::{self, BtnKind, Tk, fs};
use super::*;
use crate::ui::desktop_lookups::HostLinks;
use gpui_kit::TestSupportExt as _;
use lyrel_core::daemon::control::{CONTROL_VERSION, ControlHelloOk};
use lyrel_core::daemon::diagnostics::{
    DiagnosticSnapshot, EndpointDiagnostic, build_debug_info, build_version_info,
    evaluate_endpoint, format_uptime, unreachable_endpoint,
};
use lyrel_core::daemon::protocol::PROTOCOL_VERSION;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiagnosticCopyKind {
    Version,
    Debug,
}

impl SettingsWindow {
    pub(crate) fn render_settings_about(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::core::update::UpdatePhase;
        let tk = Tk::of(cx);
        let status = cx
            .try_global::<crate::core::update::UpdateStatus>()
            .cloned()
            .unwrap_or_default();
        let busy = matches!(
            status.phase,
            UpdatePhase::Checking
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::Verifying
                | UpdatePhase::Installing
        );
        let transferring = matches!(
            status.phase,
            UpdatePhase::Downloading { .. } | UpdatePhase::Verifying
        );
        // A staged package whose directory has since been swept away is not an
        // offer worth making.
        let ready = status
            .ready
            .clone()
            .filter(crate::core::update::PendingUpdate::is_usable);
        // "You're running the latest version" above "27.0.0 is ready to
        // install" is a contradiction, and a reachable one; the staged package
        // is the more useful claim.
        let phase_text = localized_update_phase(&status.phase)
            .filter(|_| ready.is_none() || !matches!(status.phase, UpdatePhase::UpToDate));

        let check = h_flex()
            .gap(px(8.))
            .when(transferring, |r| {
                r.child(
                    kit::button(
                        "cancel-update-download",
                        t(L10nKey::SettingsUpdateCancel),
                        BtnKind::Link,
                    )
                    .on_click(cx.listener(|_, _, _w, cx| crate::core::update::cancel_download(cx))),
                )
            })
            .child(
                kit::button(
                    "check-update-now",
                    if matches!(status.phase, UpdatePhase::Checking) {
                        t(L10nKey::SettingsUpdateChecking)
                    } else {
                        t(L10nKey::SettingsUpdateCheckNow)
                    },
                    BtnKind::Secondary,
                )
                .disabled(busy)
                .on_click(cx.listener(|_, _, _w, cx| crate::core::update::spawn_check_forced(cx))),
            )
            .into_any_element();
        let version = env!("CARGO_PKG_VERSION");
        let hero_card = v_flex()
            .p(px(18.))
            .rounded(px(10.))
            .bg(tk.k04)
            .border_1()
            .border_color(tk.k08)
            .gap(px(14.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(14.))
                            .min_w_0()
                            .child(crate::ui::window_chrome::app_logo(36.))
                            .child(
                                v_flex()
                                    .gap(px(4.))
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .text_size(fs(16.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(tk.fg)
                                                    .child("Lyrel"),
                                            )
                                            .child(
                                                div()
                                                    .px(px(7.))
                                                    .py(px(1.5))
                                                    .rounded(px(5.))
                                                    .bg(tk.k06)
                                                    .font_family(Tk::mono(cx))
                                                    .text_size(fs(11.5))
                                                    .text_color(tk.k6)
                                                    .child(format!("v{version}")),
                                            )
                                            .when_some(phase_text, |row, text| {
                                                row.child(
                                                    div()
                                                        .text_size(fs(12.))
                                                        .text_color(tk.k5)
                                                        .child(text),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(12.))
                                            .line_height(px(17.))
                                            .text_color(tk.k5)
                                            .child(t(L10nKey::SettingsAboutDesc1)),
                                    ),
                            ),
                    )
                    .child(div().flex_shrink_0().child(check)),
            )
            .child(
                h_flex()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(tk.k08)
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        Link::new("about-github")
                            .href("https://github.com/dlivxpr/lyrel")
                            .text_size(fs(12.))
                            .text_color(tk.k6)
                            .child("github.com/dlivxpr/lyrel"),
                    )
                    .child(
                        div()
                            .font_family(Tk::mono(cx))
                            .text_size(fs(11.5))
                            .text_color(tk.k45)
                            .child(format!(
                                "GUI v{version} · control v{CONTROL_VERSION}, pane v{PROTOCOL_VERSION}"
                            )),
                    ),
            )
            .into_any_element();

        let mut rows = vec![hero_card];
        if let Some(detail) = status.interrupted_install {
            let download = kit::button(
                "recover-interrupted-update",
                t(L10nKey::SettingsUpdateDownloadManually),
                BtnKind::Link,
            )
            .on_click(cx.listener(|_, _, _w, _cx| crate::core::update::open_releases_page()))
            .into_any_element();
            rows.push(
                self.settings_row(t(L10nKey::SettingsUpdateInterrupted), detail, download, cx)
                    .into_any_element(),
            );
        }
        // A failure the user can act on. Persisted, so it is still here
        // tomorrow.
        if let Some(failure) = status.failure.clone() {
            let has_update = ready.is_some() || status.available.is_some();
            let control = h_flex()
                .gap(px(12.))
                .child(
                    kit::button(
                        "update-dismiss",
                        t(L10nKey::SettingsUpdateDismiss),
                        BtnKind::Link,
                    )
                    .on_click(cx.listener(|_, _, _w, cx| crate::core::update::dismiss_failure(cx))),
                )
                .child(
                    kit::button(
                        "update-manual",
                        t(L10nKey::SettingsUpdateDownloadManually),
                        BtnKind::Link,
                    )
                    .on_click(
                        cx.listener(|_, _, _w, _cx| crate::core::update::open_releases_page()),
                    ),
                )
                .when(has_update, |controls| {
                    controls.child(
                        kit::button(
                            "update-retry",
                            t(L10nKey::SettingsUpdateRetry),
                            BtnKind::Secondary,
                        )
                        .disabled(busy)
                        .on_click(cx.listener(|_, _, window, cx| {
                            crate::core::update::confirm_install_available(window, cx)
                        })),
                    )
                })
                .into_any_element();
            rows.push(
                self.settings_row(
                    t_fmt(
                        L10nKey::SettingsUpdateFailedTitle,
                        &[("version", &failure.version)],
                    ),
                    failure.detail.clone(),
                    control,
                    cx,
                )
                .into_any_element(),
            );
        }
        // Downloaded and verified: the decision left is "may I restart".
        if let Some(pending) = ready.clone() {
            let control = h_flex()
                .gap(px(12.))
                .child(
                    kit::button(
                        "discard-ready",
                        t(L10nKey::SettingsUpdateDiscard),
                        BtnKind::Link,
                    )
                    .disabled(busy)
                    .on_click(cx.listener(|_, _, _w, cx| crate::core::update::discard_pending(cx))),
                )
                .child(
                    kit::button(
                        "install-ready",
                        t(L10nKey::SettingsUpdateInstallNow),
                        BtnKind::Primary,
                    )
                    .disabled(busy)
                    .on_click(cx.listener(|_, _, window, cx| {
                        crate::core::update::confirm_install_available(window, cx)
                    })),
                )
                .into_any_element();
            rows.push(
                self.settings_row(
                    t_fmt(
                        L10nKey::SettingsUpdateReady,
                        &[("version", &pending.version)],
                    ),
                    if pending.apply_on_launch {
                        t(L10nKey::SettingsUpdateReadyNextLaunch).to_string()
                    } else {
                        String::new()
                    },
                    control,
                    cx,
                )
                .into_any_element(),
            );
        }
        // Where the package cannot be installed for the user, the release page
        // is the whole update path; that cannot live only in a dialog that has
        // already been dismissed.
        if let Some(upd) = status.available.clone().filter(|_| ready.is_none()) {
            let action = if upd.installable {
                t(L10nKey::SettingsUpdateInstallNow)
            } else {
                t(L10nKey::SettingsUpdateViewRelease)
            };
            let control = kit::button("install-update", action, BtnKind::Primary)
                .disabled(busy)
                .on_click(cx.listener(|_, _, window, cx| {
                    crate::core::update::confirm_install_available(window, cx)
                }))
                .into_any_element();
            rows.push(
                self.settings_row(
                    t_fmt(
                        L10nKey::SettingsVersionAvailable,
                        &[("version", &upd.version)],
                    ),
                    upd.install_hint
                        .map(|hint| localized_update_install_hint(&hint))
                        .unwrap_or_default(),
                    control,
                    cx,
                )
                .into_any_element(),
            );
        }
        let settings_file = lyrel_core::core::config::config_path("config.json");
        if let Some(path) = settings_file {
            let shown = tildify(&path.to_string_lossy());
            let reveal = self
                .settings_button(
                    "reveal-settings-file",
                    t(L10nKey::SettingsReveal),
                    cx,
                    move |_, _, cx| {
                        if !path.exists() {
                            cx.global::<Config>().save();
                        }
                        cx.reveal_path(&path);
                    },
                )
                .into_any_element();
            rows.push(
                self.settings_row(t(L10nKey::SettingsSettingsFile), shown, reveal, cx)
                    .into_any_element(),
            );
        }

        let divider = || div().border_t_1().border_color(tk.k08);
        v_flex()
            .gap(px(24.))
            .child(self.settings_group(None, None, rows, cx))
            .child(divider())
            .child(self.render_settings_maintenance(cx))
            .child(divider())
            .child(self.render_settings_diagnostics(cx))
            .into_any_element()
    }

    fn render_settings_maintenance(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = cx.global::<Config>();
        let check_for_updates = cfg.check_for_updates;
        let auto_download = cfg.auto_download_updates;
        let Some(http_proxy_input) = self.active_settings().map(|s| s.http_proxy_input.clone())
        else {
            return div().into_any_element();
        };
        // Only flags a committed value: the input commits on Enter/blur.
        let http_proxy_value = http_proxy_input.read(cx).value().trim().to_string();
        let http_proxy_error = (!http_proxy_value.is_empty()
            && !lyrel_core::daemon::install::proxy::is_valid_manual(&http_proxy_value))
        .then(|| t(L10nKey::SettingsAppHttpProxyInvalid).to_string());
        let http_proxy =
            self.settings_checked_input(&http_proxy_input, FIELD_W, http_proxy_error, cx);
        let check =
            self.settings_switch("check-updates", check_for_updates, cx, |this, on, _, cx| {
                this.set_check_for_updates(on, cx)
            });
        let auto = self.settings_switch(
            "auto-download-updates",
            auto_download,
            cx,
            |this, on, _, cx| this.set_auto_download_updates(on, cx),
        );
        self.settings_group(
            Some(t(L10nKey::SettingsUpdates)),
            None,
            [
                self.settings_row(
                    t(L10nKey::SettingsAutoDownload),
                    t(L10nKey::SettingsAutoDownloadDesc),
                    auto,
                    cx,
                ),
                self.settings_row(
                    t(L10nKey::SettingsCheckUpdatesOnLaunch),
                    t(L10nKey::SettingsCheckUpdatesDesc),
                    check,
                    cx,
                ),
                self.settings_row(
                    t(L10nKey::SettingsAppHttpProxy),
                    t(L10nKey::SettingsAppHttpProxyDesc),
                    http_proxy,
                    cx,
                ),
            ]
            .map(IntoElement::into_any_element),
            cx,
        )
    }

    pub(crate) fn collect_diagnostic_endpoints(&self, cx: &App) -> Vec<EndpointDiagnostic> {
        let peers = HostLinks::connected_peers(cx);
        let mut endpoints = Vec::new();
        let mut saw_local = false;

        for (id, label, hello) in peers {
            if id.is_local() {
                saw_local = true;
            }
            endpoints.push(evaluate_endpoint(label, &hello, None));
        }

        if !saw_local {
            let local = if let Some(hello) = crate::ui::local_link::LocalLink::hello(cx) {
                evaluate_endpoint("local", &hello, None)
            } else if let Some(ver) = crate::daemon::spawn::local_daemon_version() {
                let hello = ControlHelloOk {
                    control_version: CONTROL_VERSION,
                    protocol_version: ver.protocol,
                    build: ver.build,
                    separator: std::path::MAIN_SEPARATOR,
                    home: String::new(),
                    os: Some(std::env::consts::OS.to_string()),
                    agent_environment: None,
                    features: ver.features,
                    instance: ver.instance,
                    started_at: None,
                };
                evaluate_endpoint("local", &hello, None)
            } else {
                unreachable_endpoint("local", t(L10nKey::SettingsDiagnosticsUnreachable))
            };
            endpoints.insert(0, local);
        }

        endpoints
    }

    pub(crate) fn build_diagnostic_preview(&self, kind: DiagnosticCopyKind, cx: &App) -> String {
        let cfg = cx.global::<Config>();
        let mut extra_notes = Vec::new();
        if let Some(proxy) = cfg.http_proxy.as_deref().filter(|s| !s.trim().is_empty()) {
            extra_notes.push(("http_proxy".to_string(), proxy.to_string()));
        }
        if let Some(shell) = &cfg.shell {
            if !shell.program.trim().is_empty() {
                extra_notes.push(("shell".to_string(), shell.program.clone()));
            }
            if !shell.args.is_empty() {
                extra_notes.push(("shell_args".to_string(), shell.args.join(" ")));
            }
        }
        if let Some(path) = lyrel_core::core::config::config_path("config.json") {
            extra_notes.push((
                "config_file".to_string(),
                path.to_string_lossy().into_owned(),
            ));
        }

        let ssh_agent_summary = if !cfg.ssh_agent_status_authorized {
            Some("not authorized (local inspection disabled)".to_string())
        } else {
            self.active_settings()
                .and_then(|s| s.ssh.agent_status_summary())
                .or_else(|| Some("authorized (pending refresh)".to_string()))
        };

        let snapshot = DiagnosticSnapshot {
            app_name: "Lyrel".to_string(),
            app_build: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            endpoints: self.collect_diagnostic_endpoints(cx),
            ssh_agent_summary,
            extra_notes,
        };

        match kind {
            DiagnosticCopyKind::Version => build_version_info(&snapshot),
            DiagnosticCopyKind::Debug => build_debug_info(&snapshot),
        }
    }

    pub(crate) fn open_diagnostic_preview(
        &mut self,
        kind: DiagnosticCopyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = self.build_diagnostic_preview(kind, cx);
        if let Some(s) = self.active_settings_mut() {
            s.diagnostic_preview = Some((kind, preview.clone()));
        }
        let title = match kind {
            DiagnosticCopyKind::Version => t(L10nKey::SettingsCopyVersionInfoTitle),
            DiagnosticCopyKind::Debug => t(L10nKey::SettingsCopyDebugInfoTitle),
        };
        let tk = Tk::of(cx);
        let owner = cx.weak_entity();
        let copy_owner = owner.clone();
        let close_owner = owner.clone();
        let preview_body = preview.clone();
        let cover = lyrel_ui_base::native_surface::cover(window, cx);
        window.open_dialog(cx, move |dialog, window, _| {
            let close_cover = cover.clone();
            let content = v_flex()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k45)
                        .child(t(L10nKey::SettingsDiagnosticsRedactionNotice)),
                )
                .child(
                    div()
                        .id("diagnostic-preview-text")
                        .test_support()
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .p(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(tk.k15)
                        .bg(tk.k04)
                        .font_family(gpui_kit::SharedString::from("monospace"))
                        .text_size(fs(11.5))
                        .line_height(px(17.))
                        .text_color(tk.fg)
                        .child(preview_body.clone()),
                );
            dialog
                .title(title)
                .w(window.rem_size() * 38.)
                .child(content)
                .on_ok({
                    let owner = copy_owner.clone();
                    move |_, window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.confirm_diagnostic_copy(window, cx);
                        });
                        true
                    }
                })
                .on_cancel(|_, _, _| true)
                .on_close({
                    let owner = close_owner.clone();
                    move |_, _, cx| {
                        close_cover.release(cx);
                        let _ = owner.update(cx, |this, cx| {
                            if let Some(s) = this.active_settings_mut() {
                                s.diagnostic_preview = None;
                            }
                            cx.notify();
                        });
                    }
                })
        });
        cx.notify();
    }

    pub(crate) fn confirm_diagnostic_copy(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let (_, text) = self.active_settings_mut()?.diagnostic_preview.take()?;
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
        window.push_notification(
            (
                gpui_kit::component::notification::NotificationType::Info,
                t(L10nKey::SettingsDiagnosticsCopiedNotice),
            ),
            cx,
        );
        cx.notify();
        Some(text)
    }

    fn format_endpoint_description(ep: &EndpointDiagnostic) -> String {
        if !ep.reachable {
            return ep
                .error
                .clone()
                .unwrap_or_else(|| t(L10nKey::SettingsDiagnosticsUnreachable).to_string());
        }
        let mut parts = Vec::new();
        if let Some(build) = &ep.build {
            parts.push(format!("v{build}"));
        }
        if let Some(os) = &ep.os {
            parts.push(os.clone());
        }
        if let (Some(c), Some(p)) = (ep.control_version, ep.protocol_version) {
            parts.push(format!("control v{c}, pane v{p}"));
        }
        if let Some(up) = ep.uptime_secs {
            parts.push(format!("up {}", format_uptime(up)));
        }
        parts.push(t_fmt(
            L10nKey::SettingsDiagnosticsCapabilities,
            &[("count", &ep.features.len().to_string())],
        ));
        let mut summary = parts.join(" · ");
        if !ep.incompatibilities.is_empty() {
            summary.push_str("\n");
            summary.push_str(&t_fmt(
                L10nKey::SettingsDiagnosticsIncompatibilities,
                &[("detail", &ep.incompatibilities.join("; "))],
            ));
        }
        if !ep.missing_capabilities.is_empty() {
            let detail = ep
                .missing_capabilities
                .iter()
                .map(|g| format!("{} ({})", g.capability, g.reason))
                .collect::<Vec<_>>()
                .join("; ");
            summary.push_str("\n");
            summary.push_str(&t_fmt(
                L10nKey::SettingsDiagnosticsMissingCapabilities,
                &[("detail", &detail)],
            ));
        }
        summary
    }

    fn render_settings_diagnostics(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let endpoints = self.collect_diagnostic_endpoints(cx);
        let stale_daemon = crate::daemon::spawn::local_daemon_stale_build();
        let stale_daemon_note = if crate::daemon::spawn::local_daemon_supports(
            crate::daemon::protocol::FEATURE_HANDOFF,
        ) {
            L10nKey::SettingsDaemonStaleDescInPlace
        } else {
            L10nKey::SettingsDaemonStaleDesc
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut remote_count = 0usize;

        for ep in &endpoints {
            if ep.label == "local" {
                let restart = self
                    .settings_button(
                        "restart-daemon",
                        t(L10nKey::SettingsRestartServer),
                        cx,
                        |this, window, cx| this.restart_daemon(window, cx),
                    )
                    .into_any_element();
                let mut desc = Self::format_endpoint_description(ep);
                if let Some(build) = stale_daemon.as_deref() {
                    desc.push('\n');
                    desc.push_str(&format!(
                        "{} {}",
                        t_fmt(L10nKey::SettingsDaemonStale, &[("build", build)]),
                        t(stale_daemon_note)
                    ));
                }
                rows.push(
                    self.settings_row(t(L10nKey::SettingsServer), desc, restart, cx)
                        .into_any_element(),
                );
            } else {
                remote_count += 1;
                rows.push(
                    self.settings_row(
                        t_fmt(
                            L10nKey::SettingsDiagnosticsRemoteServer,
                            &[("label", &ep.label)],
                        ),
                        Self::format_endpoint_description(ep),
                        div().into_any_element(),
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }

        if remote_count == 0 {
            rows.push(
                div()
                    .py(px(4.))
                    .text_size(fs(12.))
                    .text_color(tk.k45)
                    .child(t(L10nKey::SettingsDiagnosticsNoRemoteServers))
                    .into_any_element(),
            );
        }

        let copy_controls = h_flex()
            .gap(px(8.))
            .child(
                kit::button(
                    "copy-version-info",
                    t(L10nKey::SettingsCopyVersionInfo),
                    BtnKind::Secondary,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_diagnostic_preview(DiagnosticCopyKind::Version, window, cx);
                })),
            )
            .child(
                kit::button(
                    "copy-debug-info",
                    t(L10nKey::SettingsCopyDebugInfo),
                    BtnKind::Secondary,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_diagnostic_preview(DiagnosticCopyKind::Debug, window, cx);
                })),
            )
            .into_any_element();

        rows.push(
            self.settings_row(
                t(L10nKey::SettingsDiagnosticsCopyRow),
                t(L10nKey::SettingsDiagnosticsCopyRowDesc),
                copy_controls,
                cx,
            )
            .into_any_element(),
        );

        self.settings_group(
            Some(t(L10nKey::SettingsDiagnosticsTitle)),
            Some(t(L10nKey::SettingsDiagnosticsIntro).to_string()),
            rows,
            cx,
        )
    }
}
