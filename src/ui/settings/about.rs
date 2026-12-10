//! 设置页「about」分组：应用版本与更新状态、设置文件、更新选项与服务器诊断。

use super::kit::BtnKind;
use super::*;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::link::Link;
use gpui_kit::component::notification::NotificationType;
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::i18n::t_fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiagnosticCopyKind {
    Version,
    Debug,
}

#[derive(Clone, Debug)]
struct RemoteHostDiagnostic {
    label: String,
    summary: String,
}

/// This page's own state; add fields here instead of touching `SettingsView`.
#[derive(Default)]
pub(super) struct State {
    diagnostic_preview: Option<(DiagnosticCopyKind, String)>,
    restarting_runtime: bool,
    runtime_restart_error: Option<String>,
}

fn tildify(path: &str) -> String {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    lyrel_ui_base::path_display::abbreviate_home(path, home.as_deref()).into_owned()
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes as f64 >= KB {
        format!("{:.0} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_uptime(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m {s}s")
        }
    } else if secs < 86_400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h {m}m")
        }
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        if h == 0 {
            format!("{d}d")
        } else {
            format!("{d}d {h}h")
        }
    }
}

fn localized_update_phase(phase: &crate::core::update::UpdatePhase) -> Option<String> {
    use crate::core::update::{UpdateFailure, UpdatePhase};
    match phase {
        UpdatePhase::Idle => None,
        UpdatePhase::Checking => Some(t(L10nKey::SettingsUpdateChecking).to_string()),
        UpdatePhase::UpToDate => Some(t(L10nKey::SettingsUpdateUpToDate).to_string()),
        UpdatePhase::Downloading { received, total } => {
            if let Some(tot) = total.filter(|&tot| tot > 0) {
                let pct = received.saturating_mul(100) / tot;
                Some(t_fmt(
                    L10nKey::SettingsUpdateDownloadingPercent,
                    &[("percent", &pct.to_string()), ("size", &format_bytes(tot))],
                ))
            } else {
                Some(t_fmt(
                    L10nKey::SettingsUpdateDownloadingBytes,
                    &[("received", &format_bytes(*received))],
                ))
            }
        }
        UpdatePhase::Verifying => Some(t(L10nKey::SettingsUpdateVerifying).to_string()),
        UpdatePhase::Installing => Some(t(L10nKey::SettingsUpdateInstalling).to_string()),
        UpdatePhase::Failed(UpdateFailure::Check(err)) => {
            Some(t_fmt(L10nKey::SettingsUpdateCheckFailed, &[("error", err)]))
        }
        UpdatePhase::Failed(UpdateFailure::Prepare(err)) => Some(t_fmt(
            L10nKey::SettingsUpdatePrepareFailed,
            &[("error", err)],
        )),
        UpdatePhase::Failed(UpdateFailure::Launch(err)) => Some(t_fmt(
            L10nKey::SettingsUpdateLaunchFailed,
            &[("error", err)],
        )),
    }
}

fn localized_update_install_hint(hint: &crate::core::update::UpdateInstallHint) -> String {
    use crate::core::update::UpdateInstallHint;
    match hint {
        #[cfg(target_os = "macos")]
        UpdateInstallHint::UnsupportedMacos => {
            t(L10nKey::SettingsUpdateUnsupportedMacos).to_string()
        }
        #[cfg(target_os = "windows")]
        UpdateInstallHint::UnsupportedWindows => {
            t(L10nKey::SettingsUpdateUnsupportedWindows).to_string()
        }
        #[cfg(target_os = "windows")]
        UpdateInstallHint::WindowsAllUsersInstall => {
            t(L10nKey::SettingsUpdateWindowsAllUsers).to_string()
        }
        UpdateInstallHint::MissingPackage(asset) => {
            t_fmt(L10nKey::SettingsUpdateMissingPackage, &[("asset", asset)])
        }
        UpdateInstallHint::MissingChecksums => {
            t(L10nKey::SettingsUpdateMissingChecksums).to_string()
        }
    }
}

fn redact_proxy(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((scheme, rest)) = trimmed.split_once("://")
        && let Some((_, host_part)) = rest.rsplit_once('@')
    {
        return format!("{scheme}://***@{host_part}");
    }
    trimmed.to_string()
}

fn collect_remote_hosts(cx: &App) -> Vec<RemoteHostDiagnostic> {
    HostRegistry::entries(cx)
        .into_iter()
        .filter(|(id, _, _)| !id.is_local())
        .map(|(id, alias, host)| {
            let label = alias
                .filter(|a| !a.trim().is_empty())
                .unwrap_or_else(|| format!("host-{:016x}", id.0));
            let mut parts = Vec::new();
            if let Some(os) = host.os().filter(|s| !s.trim().is_empty()) {
                parts.push(os.to_string());
            }
            parts.push(format!("sep '{}'", host.separator()));
            parts.push(format!("id {:016x}", id.0));
            parts.push("connected".to_string());
            RemoteHostDiagnostic {
                label,
                summary: parts.join(" · "),
            }
        })
        .collect()
}

impl SettingsView {
    fn format_runtime_summary(&self) -> String {
        if self.page_about.restarting_runtime {
            return "正在重启 lyrel runtime…".to_string();
        }
        match &self.runtime_status {
            Some(rt) => format!(
                "v{} · {} · PID {} · wire v{} · {} terminals · {} workspaces · up {}",
                rt.build,
                rt.os,
                rt.pid,
                lyrel_wire::push::VERSION,
                rt.terminals,
                rt.workspaces,
                format_uptime(rt.uptime_secs)
            ),
            None if self.loading_runtime_status => "正在查询 lyrel runtime 状态…".to_string(),
            None => "lyrel runtime 按需自启动（就绪）".to_string(),
        }
    }

    fn refresh_local_runtime_status(&mut self, cx: &mut Context<Self>) {
        if self.loading_runtime_status || self.page_about.restarting_runtime {
            return;
        }
        self.loading_runtime_status = true;
        self.runtime_status = None;
        self.page_about.runtime_restart_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let info = cx
                .background_executor()
                .spawn(async move { crate::core::runtime_client::local_runtime_status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.runtime_status = info;
                this.loading_runtime_status = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn restart_local_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_about.restarting_runtime {
            return;
        }
        self.page_about.restarting_runtime = true;
        self.page_about.runtime_restart_error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::core::runtime_client::restart_local_runtime() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.page_about.restarting_runtime = false;
                match result {
                    Ok(info) => {
                        this.runtime_status = Some(info);
                        this.loading_runtime_status = false;
                        this.page_about.runtime_restart_error = None;
                        window.push_notification(
                            (NotificationType::Success, "lyrel runtime 已重启"),
                            cx,
                        );
                    }
                    Err(err) => {
                        let detail = format!("{err:#}");
                        this.page_about.runtime_restart_error = Some(detail.clone());
                        window.push_notification(
                            (
                                NotificationType::Error,
                                format!("重启 lyrel runtime 失败：{detail}"),
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn build_about_diagnostic_preview(
        &self,
        kind: DiagnosticCopyKind,
        cfg: &lyrel_foundation::core::config::Config,
        cx: &App,
    ) -> String {
        let version = env!("CARGO_PKG_VERSION");
        let os = std::env::consts::OS;
        let arch = std::env::consts::ARCH;
        let wire_version = lyrel_wire::push::VERSION;
        let rt_summary = self.format_runtime_summary();
        let remote_hosts = collect_remote_hosts(cx);

        match kind {
            DiagnosticCopyKind::Version => {
                let mut lines = vec![
                    format!("Lyrel v{version} ({os} {arch})"),
                    format!("Wire: v{wire_version} (next-runtime)"),
                    format!("Runtime: {rt_summary}"),
                ];
                if !remote_hosts.is_empty() {
                    lines.push(format!("Remote Hosts: {}", remote_hosts.len()));
                }
                lines.join("\n")
            }
            DiagnosticCopyKind::Debug => {
                let mut lines = vec![
                    format!("App: Lyrel v{version}"),
                    format!("Platform: {os} {arch}"),
                    format!("Protocol: wire v{wire_version} (next-runtime)"),
                    format!("Runtime: {rt_summary}"),
                ];
                if remote_hosts.is_empty() {
                    lines.push("Remote Hosts: none".to_string());
                } else {
                    lines.push(format!("Remote Hosts: {}", remote_hosts.len()));
                    for remote in &remote_hosts {
                        lines.push(format!("  - {}: {}", remote.label, remote.summary));
                    }
                }
                if let Some(path) = lyrel_foundation::core::config::config_path("config.json") {
                    lines.push(format!("Config: {}", tildify(&path.to_string_lossy())));
                }
                if let Some(proxy) = cfg.http_proxy.as_deref().filter(|s| !s.trim().is_empty()) {
                    lines.push(format!("HTTP Proxy: {}", redact_proxy(proxy)));
                }
                if let Some(shell) = &cfg.shell {
                    if !shell.program.trim().is_empty() {
                        lines.push(format!("Shell: {}", shell.program));
                    }
                    if !shell.args.is_empty() {
                        lines.push(format!("Shell Args: {}", shell.args.join(" ")));
                    }
                }
                lines.join("\n")
            }
        }
    }

    fn open_about_diagnostic_preview(
        &mut self,
        kind: DiagnosticCopyKind,
        cfg: &lyrel_foundation::core::config::Config,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = self.build_about_diagnostic_preview(kind, cfg, cx);
        self.page_about.diagnostic_preview = Some((kind, preview.clone()));
        let title = match kind {
            DiagnosticCopyKind::Version => t(L10nKey::SettingsCopyVersionInfoTitle),
            DiagnosticCopyKind::Debug => t(L10nKey::SettingsCopyDebugInfoTitle),
        };
        let tk = Tk::of(cx);
        let owner = cx.entity().downgrade();
        let copy_owner = owner.clone();
        let close_owner = owner;
        let preview_body = preview;
        let cover = lyrel_ui_base::native_surface::cover(window, cx);
        window.open_dialog(cx, move |dialog, window, cx| {
            let close_cover = cover.clone();
            let content = v_flex()
                .gap(fs(10.))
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
                        .max_h(fs(300.))
                        .overflow_y_scroll()
                        .p(fs(10.))
                        .rounded(fs(6.))
                        .border_1()
                        .border_color(tk.k15)
                        .bg(tk.k04)
                        .font_family(Tk::mono(cx))
                        .text_size(fs(11.5))
                        .line_height(fs(17.))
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
                            this.confirm_about_diagnostic_copy(window, cx);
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
                            this.page_about.diagnostic_preview = None;
                            cx.notify();
                        });
                    }
                })
        });
        cx.notify();
    }

    fn confirm_about_diagnostic_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, text)) = self.page_about.diagnostic_preview.take() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification(
            (
                NotificationType::Info,
                t(L10nKey::SettingsDiagnosticsCopiedNotice),
            ),
            cx,
        );
        cx.notify();
    }

    #[inline(never)]
    pub(super) fn render_sec_about(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        use crate::core::update::UpdatePhase;

        self.ensure_runtime_status_loaded(cx);
        if self.proxy_input.is_none() {
            let initial_proxy = cfg.http_proxy.clone().unwrap_or_default();
            let inp = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("http://127.0.0.1:7890")
                    .default_value(initial_proxy)
            });
            let sub = cx.subscribe_in(&inp, window, |this, inp, ev, window, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let val = inp.read(cx).value().trim().to_string();
                    if val.is_empty() || lyrel_foundation::proxy::is_valid_manual(&val) {
                        this.mutate_config(window, cx, move |c| {
                            c.http_proxy = if val.is_empty() { None } else { Some(val) };
                        });
                    } else {
                        cx.notify();
                    }
                }
            });
            self.proxy_input = Some(inp);
            self._proxy_sub = Some(sub);
        }

        let tk = Tk::of(cx);
        let entity_weak = cx.entity().downgrade();
        let matches_query = |title: &str, desc: &str| -> bool {
            query_lower.is_empty()
                || title.to_ascii_lowercase().contains(query_lower)
                || desc.to_ascii_lowercase().contains(query_lower)
        };
        let show_cfg_row = |title: &str, desc: &str, modified: bool| -> bool {
            if only_modified && !modified {
                return false;
            }
            matches_query(title, desc)
        };
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };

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
        let ready = status
            .ready
            .clone()
            .filter(crate::core::update::PendingUpdate::is_usable);
        let phase_text = localized_update_phase(&status.phase)
            .filter(|_| ready.is_none() || !matches!(status.phase, UpdatePhase::UpToDate));
        let version = env!("CARGO_PKG_VERSION");

        // ── Group 1: Hero card + update status rows + settings file ─────
        let mut top_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        let show_hero = !only_modified
            && (query_lower.is_empty()
                || matches_query("Lyrel", t(L10nKey::SettingsAboutDesc1))
                || matches_query(
                    t(L10nKey::SettingsUpdateCheckNow),
                    phase_text.as_deref().unwrap_or_default(),
                ));
        if show_hero {
            let check_controls = h_flex()
                .items_center()
                .gap(fs(8.))
                .when(transferring, |r| {
                    r.child(
                        kit::button(
                            "cancel-update-download",
                            t(L10nKey::SettingsUpdateCancel),
                            BtnKind::Link,
                        )
                        .on_click(|_, _, cx| crate::core::update::cancel_download(cx)),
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
                    .on_click(|_, _, cx| {
                        crate::core::update::spawn_check_forced(cx);
                    }),
                );

            let hero_card = v_flex()
                .p(fs(18.))
                .rounded(fs(10.))
                .bg(tk.k04)
                .border_1()
                .border_color(tk.k08)
                .gap(fs(14.))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap(fs(16.))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(fs(14.))
                                .min_w_0()
                                .child(crate::ui::window_chrome::app_logo(36.))
                                .child(
                                    v_flex()
                                        .gap(fs(4.))
                                        .min_w_0()
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .gap(fs(8.))
                                                .child(
                                                    div()
                                                        .text_size(fs(16.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(tk.fg)
                                                        .child("Lyrel"),
                                                )
                                                .child(
                                                    div()
                                                        .px(fs(7.))
                                                        .py(fs(1.5))
                                                        .rounded(fs(5.))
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
                                                .line_height(fs(17.))
                                                .text_color(tk.k5)
                                                .child(t(L10nKey::SettingsAboutDesc1)),
                                        ),
                                ),
                        )
                        .child(div().flex_shrink_0().child(check_controls)),
                )
                .child(
                    h_flex()
                        .pt(fs(12.))
                        .border_t_1()
                        .border_color(tk.k08)
                        .items_center()
                        .justify_between()
                        .gap(fs(12.))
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
                                    "GUI v{version} · wire v{} · next-runtime",
                                    lyrel_wire::push::VERSION
                                )),
                        ),
                )
                .into_any_element();
            top_rows.push(hero_card);

            if let Some(detail) = status.interrupted_install.clone() {
                let download = kit::button(
                    "recover-interrupted-update",
                    t(L10nKey::SettingsUpdateDownloadManually),
                    BtnKind::Link,
                )
                .on_click(|_, _, _| crate::core::update::open_releases_page());
                top_rows.push(pref_row(
                    t(L10nKey::SettingsUpdateInterrupted),
                    detail,
                    download,
                    cx,
                ));
            }

            if let Some(failure) = status.failure.clone() {
                let has_update = ready.is_some() || status.available.is_some();
                let control = h_flex()
                    .items_center()
                    .gap(fs(12.))
                    .child(
                        kit::button(
                            "update-dismiss",
                            t(L10nKey::SettingsUpdateDismiss),
                            BtnKind::Link,
                        )
                        .on_click(|_, _, cx| crate::core::update::dismiss_failure(cx)),
                    )
                    .child(
                        kit::button(
                            "update-manual",
                            t(L10nKey::SettingsUpdateDownloadManually),
                            BtnKind::Link,
                        )
                        .on_click(|_, _, _| crate::core::update::open_releases_page()),
                    )
                    .when(has_update, |controls| {
                        controls.child(
                            kit::button(
                                "update-retry",
                                t(L10nKey::SettingsUpdateRetry),
                                BtnKind::Secondary,
                            )
                            .disabled(busy)
                            .on_click(|_, window, cx| {
                                crate::core::update::confirm_install_available(window, cx);
                            }),
                        )
                    });
                top_rows.push(pref_row(
                    t_fmt(
                        L10nKey::SettingsUpdateFailedTitle,
                        &[("version", &failure.version)],
                    ),
                    failure.detail,
                    control,
                    cx,
                ));
            }

            if let Some(pending) = ready.clone() {
                let desc = if pending.apply_on_launch {
                    t(L10nKey::SettingsUpdateReadyNextLaunch).to_string()
                } else {
                    String::new()
                };
                let control = h_flex()
                    .items_center()
                    .gap(fs(12.))
                    .child(
                        kit::button(
                            "discard-ready",
                            t(L10nKey::SettingsUpdateDiscard),
                            BtnKind::Link,
                        )
                        .disabled(busy)
                        .on_click(|_, _, cx| crate::core::update::discard_pending(cx)),
                    )
                    .child(
                        kit::button(
                            "install-ready",
                            t(L10nKey::SettingsUpdateInstallNow),
                            BtnKind::Primary,
                        )
                        .disabled(busy)
                        .on_click(|_, window, cx| {
                            crate::core::update::confirm_install_available(window, cx);
                        }),
                    );
                top_rows.push(pref_row(
                    t_fmt(
                        L10nKey::SettingsUpdateReady,
                        &[("version", &pending.version)],
                    ),
                    desc,
                    control,
                    cx,
                ));
            }

            if let Some(upd) = status.available.clone().filter(|_| ready.is_none()) {
                let control = if upd.installable {
                    let upd_for_stage = upd.clone();
                    h_flex()
                        .items_center()
                        .gap(fs(12.))
                        .child(
                            kit::button(
                                "stage-update-next-launch",
                                t(L10nKey::UpdateDialogNextLaunch),
                                BtnKind::Link,
                            )
                            .disabled(busy)
                            .on_click(move |_, _, cx| {
                                crate::core::update::stage_for_next_launch(
                                    upd_for_stage.clone(),
                                    cx,
                                );
                            }),
                        )
                        .child(
                            kit::button(
                                "install-update",
                                t(L10nKey::SettingsUpdateInstallNow),
                                BtnKind::Primary,
                            )
                            .disabled(busy)
                            .on_click(|_, window, cx| {
                                crate::core::update::confirm_install_available(window, cx);
                            }),
                        )
                        .into_any_element()
                } else {
                    kit::button(
                        "install-update",
                        t(L10nKey::SettingsUpdateViewRelease),
                        BtnKind::Primary,
                    )
                    .disabled(busy)
                    .on_click(|_, _, _| {
                        crate::core::update::open_releases_page();
                    })
                    .into_any_element()
                };
                top_rows.push(pref_row(
                    t_fmt(
                        L10nKey::SettingsVersionAvailable,
                        &[("version", &upd.version)],
                    ),
                    upd.install_hint
                        .as_ref()
                        .map(localized_update_install_hint)
                        .unwrap_or_default(),
                    control,
                    cx,
                ));
            }
        }

        if !only_modified
            && let Some(path) = lyrel_foundation::core::config::config_path("config.json")
        {
            let shown = tildify(&path.to_string_lossy());
            if matches_query(t(L10nKey::SettingsSettingsFile), &shown) {
                let reveal_path = path.clone();
                let reveal = kit::button(
                    "reveal-settings-file",
                    t(L10nKey::SettingsReveal),
                    BtnKind::Secondary,
                )
                .on_click(move |_, _, cx| {
                    if !reveal_path.exists()
                        && let Some(cfg_global) = cx.try_global::<Config>()
                    {
                        cfg_global.save();
                    }
                    cx.reveal_path(&reveal_path);
                });
                top_rows.push(pref_row(
                    t(L10nKey::SettingsSettingsFile),
                    shown,
                    reveal,
                    cx,
                ));
            }
        }

        // ── Group 2: Updates ────────────────────────────────────────────
        let mut update_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_cfg_row(
            t(L10nKey::SettingsAutoDownload),
            t(L10nKey::SettingsAutoDownloadDesc),
            cfg.auto_download_updates != defaults.auto_download_updates,
        ) {
            update_rows.push(pref_row(
                t(L10nKey::SettingsAutoDownload),
                t(L10nKey::SettingsAutoDownloadDesc),
                toggle_cfg(
                    "auto-download-updates",
                    cfg.auto_download_updates,
                    |c, v| c.auto_download_updates = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_cfg_row(
            t(L10nKey::SettingsCheckUpdatesOnLaunch),
            t(L10nKey::SettingsCheckUpdatesDesc),
            cfg.check_for_updates != defaults.check_for_updates,
        ) {
            update_rows.push(pref_row(
                t(L10nKey::SettingsCheckUpdatesOnLaunch),
                t(L10nKey::SettingsCheckUpdatesDesc),
                toggle_cfg(
                    "check-updates",
                    cfg.check_for_updates,
                    |c, v| c.check_for_updates = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_cfg_row(
            t(L10nKey::SettingsAppHttpProxy),
            t(L10nKey::SettingsAppHttpProxyDesc),
            cfg.http_proxy != defaults.http_proxy,
        ) && let Some(proxy_input) = &self.proxy_input
        {
            let proxy_value = proxy_input.read(cx).value().trim().to_string();
            let proxy_error = (!proxy_value.is_empty()
                && !lyrel_foundation::proxy::is_valid_manual(&proxy_value))
            .then(|| t(L10nKey::SettingsAppHttpProxyInvalid).to_string());
            let focused = proxy_input.read(cx).focus_handle(cx).is_focused(window);
            let field = v_flex()
                .items_end()
                .gap(fs(4.))
                .child(
                    kit::text_field(proxy_input, focused, proxy_error.is_some(), &tk, cx)
                        .w(fs(kit::CONTROL_W)),
                )
                .when_some(proxy_error, |col, err| {
                    col.child(
                        div()
                            .max_w(fs(220.))
                            .text_size(fs(12.))
                            .text_color(tk.danger)
                            .child(err),
                    )
                });
            update_rows.push(pref_row(
                t(L10nKey::SettingsAppHttpProxy),
                t(L10nKey::SettingsAppHttpProxyDesc),
                field,
                cx,
            ));
        }

        // ── Group 3: Diagnostics ────────────────────────────────────────
        let mut diag_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if !only_modified {
            let rt_summary = self.format_runtime_summary();
            let restarting = self.page_about.restarting_runtime;
            if matches_query("lyrel runtime", &rt_summary)
                || matches_query(t(L10nKey::SettingsServer), &rt_summary)
                || matches_query(t(L10nKey::SettingsRestartServer), "")
            {
                let rt_controls = h_flex()
                    .items_center()
                    .gap(fs(8.))
                    .child(
                        kit::button("about-refresh-rt", "刷新 runtime 状态", BtnKind::Secondary)
                            .disabled(restarting || self.loading_runtime_status)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_local_runtime_status(cx);
                            })),
                    )
                    .child(
                        kit::button(
                            "about-restart-rt",
                            if restarting {
                                "正在重启…"
                            } else {
                                t(L10nKey::SettingsRestartServer)
                            },
                            BtnKind::Secondary,
                        )
                        .disabled(restarting)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.restart_local_runtime(window, cx);
                        })),
                    );
                diag_rows.push(pref_row("lyrel runtime", rt_summary, rt_controls, cx));
                if let Some(err) = &self.page_about.runtime_restart_error {
                    diag_rows.push(
                        div()
                            .pb(fs(6.))
                            .text_size(fs(12.))
                            .text_color(tk.danger)
                            .child(format!("重启 lyrel runtime 失败：{err}"))
                            .into_any_element(),
                    );
                }
            }
            let remote_hosts = collect_remote_hosts(cx);
            if remote_hosts.is_empty() {
                if query_lower.is_empty()
                    || matches_query(t(L10nKey::SettingsDiagnosticsNoRemoteServers), "")
                {
                    diag_rows.push(
                        div()
                            .py(fs(4.))
                            .text_size(fs(12.))
                            .text_color(tk.k45)
                            .child(t(L10nKey::SettingsDiagnosticsNoRemoteServers))
                            .into_any_element(),
                    );
                }
            } else {
                for remote in remote_hosts {
                    let title = t_fmt(
                        L10nKey::SettingsDiagnosticsRemoteServer,
                        &[("label", &remote.label)],
                    );
                    if matches_query(&title, &remote.summary) {
                        diag_rows.push(pref_row(title, remote.summary, div(), cx));
                    }
                }
            }
            if matches_query(
                t(L10nKey::SettingsDiagnosticsCopyRow),
                t(L10nKey::SettingsDiagnosticsCopyRowDesc),
            ) {
                let cfg_for_ver = cfg.clone();
                let cfg_for_dbg = cfg.clone();
                let copy_controls = h_flex()
                    .gap(fs(8.))
                    .child(
                        kit::button(
                            "copy-version-info",
                            t(L10nKey::SettingsCopyVersionInfo),
                            BtnKind::Secondary,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_about_diagnostic_preview(
                                    DiagnosticCopyKind::Version,
                                    &cfg_for_ver,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        kit::button(
                            "copy-debug-info",
                            t(L10nKey::SettingsCopyDebugInfo),
                            BtnKind::Secondary,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_about_diagnostic_preview(
                                    DiagnosticCopyKind::Debug,
                                    &cfg_for_dbg,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    );
                diag_rows.push(pref_row(
                    t(L10nKey::SettingsDiagnosticsCopyRow),
                    t(L10nKey::SettingsDiagnosticsCopyRowDesc),
                    copy_controls,
                    cx,
                ));
            }
        }

        // ── Assemble groups with hairline dividers ──────────────────────
        let mut groups: Vec<gpui_kit::AnyElement> = Vec::new();
        if !top_rows.is_empty() {
            groups.push(v_flex().w_full().children(top_rows).into_any_element());
        }
        if !update_rows.is_empty() {
            groups.push(
                v_flex()
                    .w_full()
                    .child(kit::section_head(t(L10nKey::SettingsUpdates), None, &tk))
                    .children(update_rows)
                    .into_any_element(),
            );
        }
        if !diag_rows.is_empty() {
            groups.push(
                v_flex()
                    .w_full()
                    .child(kit::section_head(
                        t(L10nKey::SettingsDiagnosticsTitle),
                        Some(t(L10nKey::SettingsDiagnosticsIntro).to_string()),
                        &tk,
                    ))
                    .children(diag_rows)
                    .into_any_element(),
            );
        }

        let mut root = v_flex().w_full().gap(fs(24.));
        for (ix, group) in groups.into_iter().enumerate() {
            if ix > 0 {
                root = root.child(div().border_t_1().border_color(tk.k08));
            }
            root = root.child(group);
        }
        root.into_any_element()
    }
}
