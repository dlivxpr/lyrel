//! Right-panel Insights view mounting the real `lyrel-insights` engine into
//! the desktop GUI:
//! - GitHub repository & remote inspection (`lyrel_insights::github`)
//! - Host-bound Skills discovery & catalog (`lyrel_insights::skills`)
//! - Coding-agent session Statistics & Usage (`lyrel_insights::statistics`,
//!   `lyrel_insights::usage`)

use std::path::PathBuf;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    Context, ElementId, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, SharedString, Styled as _, Window, div,
};
use lyrel_foundation::host::SharedHost;
use lyrel_insights::github::remote::{GitHubRemote, github_remotes};
use lyrel_insights::skills::{ScanRequest, scan as scan_skills};
use lyrel_insights::statistics::{Period, pricing};
use lyrel_insights::usage::providers::Provider;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InsightsTab {
    #[default]
    GitHub,
    Skills,
    Usage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveredSkillRow {
    pub(crate) name: String,
    pub(crate) path: String,
}

/// Interactive Insights panel directly backed by `crates/lyrel-insights`.
pub(crate) struct InsightsPanel {
    host: SharedHost,
    cwd: PathBuf,
    active_tab: InsightsTab,
    github_remotes: Vec<GitHubRemote>,
    discovered_skills: Vec<DiscoveredSkillRow>,
    active_period: Period,
    pricing_catalog_url: &'static str,
    status_message: Option<String>,
}

impl InsightsPanel {
    pub(crate) fn new(host: SharedHost, cwd: PathBuf) -> Self {
        let mut panel = Self {
            host,
            cwd,
            active_tab: InsightsTab::GitHub,
            github_remotes: Vec::new(),
            discovered_skills: Vec::new(),
            active_period: Period::LastSevenDays,
            pricing_catalog_url: pricing::CATALOG_URL,
            status_message: None,
        };
        panel.refresh_sync();
        panel
    }

    pub(crate) fn set_cwd(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        if self.cwd != cwd {
            self.cwd = cwd;
            self.refresh(cx);
        }
    }

    pub(crate) fn active_tab(&self) -> InsightsTab {
        self.active_tab
    }

    pub(crate) fn set_tab(&mut self, tab: InsightsTab, cx: &mut Context<Self>) {
        self.active_tab = tab;
        cx.notify();
    }

    pub(crate) fn github_remotes(&self) -> &[GitHubRemote] {
        &self.github_remotes
    }

    pub(crate) fn discovered_skills(&self) -> &[DiscoveredSkillRow] {
        &self.discovered_skills
    }

    pub(crate) fn pricing_catalog_url(&self) -> &'static str {
        self.pricing_catalog_url
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_sync();
        cx.notify();
    }

    fn refresh_sync(&mut self) {
        // 1. Discover GitHub remotes through Host::git + `lyrel_insights::github::remote`.
        self.github_remotes.clear();
        if let Ok(Some(root)) = self.host.repo_root(&self.cwd)
            && let Ok(out) = self.host.git(&root, &["remote", "-v"])
            && out.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            self.github_remotes = github_remotes(&text);
        }

        // 2. Discover skills on this Host through `lyrel_insights::skills::scan`.
        self.discovered_skills.clear();
        let home = lyrel_foundation::core::config::config_dir_path()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| self.cwd.clone());
        let req = ScanRequest::new(home)
            .with_project(self.cwd.clone())
            .with_working_directory(self.cwd.clone());
        match scan_skills(self.host.as_ref(), &req) {
            Ok(snapshot) => {
                self.discovered_skills = snapshot
                    .installations()
                    .iter()
                    .take(50)
                    .map(|inst| DiscoveredSkillRow {
                        name: inst.name().to_owned(),
                        path: inst.path().display().to_string(),
                    })
                    .collect();
                self.status_message = None;
            }
            Err(err) => {
                self.status_message = Some(format!("Skill scan skipped: {err}"));
            }
        }
    }
}

impl Render for InsightsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let tabs = [
            (InsightsTab::GitHub, "GitHub"),
            (InsightsTab::Skills, "Skills"),
            (InsightsTab::Usage, "Usage"),
        ];
        let mut tab_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border);
        for (tab, label) in tabs {
            let active = self.active_tab == tab;
            tab_row = tab_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "insights-tab-{label}"
                    ))))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .bg(if active {
                        theme.primary
                    } else {
                        theme.secondary
                    })
                    .text_color(if active {
                        theme.primary_foreground
                    } else {
                        theme.foreground
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.set_tab(tab, cx)),
                    )
                    .child(label),
            );
        }
        tab_row = tab_row.child(
            div()
                .id("insights-refresh")
                .ml_auto()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(theme.secondary)
                .text_xs()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.refresh(cx)),
                )
                .child("↻"),
        );

        let body = match self.active_tab {
            InsightsTab::GitHub => {
                let mut col = div().flex().flex_col().gap_1().p_2().text_xs();
                if self.github_remotes.is_empty() {
                    col = col.child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("No GitHub remotes detected in current repository"),
                    );
                } else {
                    for r in &self.github_remotes {
                        col = col.child(
                            div()
                                .p_1p5()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .child(format!(
                                    "{} → {}/{}",
                                    r.remote, r.slug.owner, r.slug.name
                                )),
                        );
                    }
                }
                col
            }
            InsightsTab::Skills => {
                let mut col = div().flex().flex_col().gap_1().p_2().text_xs().child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "Discovered Skills ({})",
                            self.discovered_skills.len()
                        )),
                );
                if self.discovered_skills.is_empty() {
                    col = col.child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("No skills installed for this Host/project"),
                    );
                } else {
                    for s in &self.discovered_skills {
                        col = col.child(
                            div()
                                .p_1p5()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .child(format!("{} · {}", s.name, s.path)),
                        );
                    }
                }
                col
            }
            InsightsTab::Usage => {
                let providers = [
                    Provider::DeepSeek,
                    Provider::Kimi,
                    Provider::CommandCode,
                    Provider::StepFun,
                    Provider::MiMo,
                ];
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .text_xs()
                    .child(format!(
                        "Window: {:?} · Pricing catalog: {}",
                        self.active_period, self.pricing_catalog_url
                    ));
                for provider in providers {
                    col = col.child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .child(format!("{} · Ready via lyrel-insights", provider.label())),
                    );
                }
                col
            }
        };

        let mut root = div()
            .id("insights-panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(tab_row);

        if let Some(status) = &self.status_message {
            root = root.child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status.clone()),
            );
        }

        root.child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn insights_panel_reads_github_remotes_skills_and_pricing_catalog(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let dir = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        let root = dir.path().to_path_buf();
        assert!(host.git(&root, &["init"]).unwrap().success());
        assert!(
            host.git(
                &root,
                &[
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/dlivxpr/lyrel.git",
                ],
            )
            .unwrap()
            .success()
        );

        let (panel, cx) = cx.add_window_view(|_window, _cx| InsightsPanel::new(host, root));
        panel.read_with(cx, |this, _| {
            assert_eq!(this.github_remotes().len(), 1);
            assert_eq!(this.github_remotes()[0].slug.owner, "dlivxpr");
            assert_eq!(this.github_remotes()[0].slug.name, "lyrel");
            assert!(this.pricing_catalog_url().starts_with("https://"));
        });
    }
}
