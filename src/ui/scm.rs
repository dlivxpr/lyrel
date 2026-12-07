//! Host-routed Git / Source Control panel for Next workspaces.
//!
//! Runs every git query (`status`, `branch`, `diff`, `log`, `add`, `restore`,
//! `commit`) through [`SharedHost::git`] — never spawning `git` directly in the
//! GUI. Clicking a changed file opens a live `BlockView::Diff` in the canvas.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use lyrel_foundation::host::SharedHost;

/// Callback invoked when the user clicks a changed file in SCM to inspect its
/// diff in the workspace canvas (`path`, `staged`, `original`, `modified`).
pub(crate) type OpenDiffHandler =
    Arc<dyn Fn(String, bool, Option<String>, Option<String>, &mut Window, &mut App) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScmEntry {
    pub(crate) path: String,
    pub(crate) index_status: char,
    pub(crate) worktree_status: char,
}

impl ScmEntry {
    pub(crate) fn is_staged(&self) -> bool {
        self.index_status != ' ' && self.index_status != '?'
    }

    pub(crate) fn is_unstaged(&self) -> bool {
        self.worktree_status != ' ' || self.index_status == '?'
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommitSummary {
    pub(crate) short_hash: String,
    pub(crate) subject: String,
    pub(crate) author: String,
}

/// Interactive Git / SCM panel bound to one [`SharedHost`] and repository root.
pub(crate) struct ScmPanel {
    host: SharedHost,
    cwd: PathBuf,
    repo_root: Option<PathBuf>,
    branch: String,
    entries: Vec<ScmEntry>,
    commits: Vec<CommitSummary>,
    commit_input: Entity<InputState>,
    status_message: Option<String>,
    on_open_diff: Option<OpenDiffHandler>,
}

impl ScmPanel {
    pub(crate) fn new(
        host: SharedHost,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let commit_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Commit message..."));
        let mut panel = Self {
            host,
            cwd,
            repo_root: None,
            branch: String::new(),
            entries: Vec::new(),
            commits: Vec::new(),
            commit_input,
            status_message: None,
            on_open_diff: None,
        };
        panel.reload_sync();
        panel
    }

    pub(crate) fn set_open_diff_handler(&mut self, handler: OpenDiffHandler) {
        self.on_open_diff = Some(handler);
    }

    pub(crate) fn branch(&self) -> &str {
        &self.branch
    }

    pub(crate) fn entries(&self) -> &[ScmEntry] {
        &self.entries
    }

    pub(crate) fn commits(&self) -> &[CommitSummary] {
        &self.commits
    }

    pub(crate) fn set_cwd(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        if self.cwd != cwd {
            self.cwd = cwd;
            self.refresh(cx);
        }
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.reload_sync();
        cx.notify();
    }

    pub(crate) fn stage_path(&mut self, path: &str, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let out = self.host.git(&root, &["add", "--", path])?;
        if !out.success() {
            anyhow::bail!("git add failed: {}", out.stderr_trimmed());
        }
        self.status_message = Some(format!("Staged {path}"));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn unstage_path(
        &mut self,
        path: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let out = self.host.git(&root, &["reset", "HEAD", "--", path])?;
        if !out.success() {
            // Initial-commit repos have no HEAD yet; fall back to `rm --cached`.
            let fallback = self.host.git(&root, &["rm", "--cached", "--", path])?;
            if !fallback.success() {
                anyhow::bail!("git unstage failed: {}", fallback.stderr_trimmed());
            }
        }
        self.status_message = Some(format!("Unstaged {path}"));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn commit(
        &mut self,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            anyhow::bail!("commit message cannot be empty");
        }
        let root = self.require_repo_root()?;
        let out = self.host.git(&root, &["commit", "-m", trimmed])?;
        if !out.success() {
            anyhow::bail!("git commit failed: {}", out.stderr_trimmed());
        }
        self.commit_input.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        self.status_message = Some(format!("Committed: {trimmed}"));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn load_diff_pair(
        &self,
        rel_path: &str,
        staged: bool,
    ) -> (Option<String>, Option<String>) {
        let Some(root) = &self.repo_root else {
            return (None, None);
        };
        let head_spec = format!("HEAD:{rel_path}");
        let index_spec = format!(":{rel_path}");
        let original = self
            .host
            .git(
                root,
                &["show", if staged { &head_spec } else { &index_spec }],
            )
            .ok()
            .filter(|o| o.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        let modified = if staged {
            self.host
                .git(root, &["show", &index_spec])
                .ok()
                .filter(|o| o.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            let full = self.host.join(root, rel_path);
            self.host
                .read_file(&full, 2 * 1024 * 1024)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
        };
        (original, modified)
    }

    fn require_repo_root(&self) -> anyhow::Result<PathBuf> {
        self.repo_root
            .clone()
            .ok_or_else(|| anyhow::anyhow!("not inside a git repository"))
    }

    fn reload_sync(&mut self) {
        self.repo_root = self.host.repo_root(&self.cwd).ok().flatten();
        let Some(root) = self.repo_root.clone() else {
            self.branch.clear();
            self.entries.clear();
            self.commits.clear();
            return;
        };

        self.branch = self
            .host
            .git(&root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .filter(|o| o.success())
            .map(|o| o.stdout_trimmed())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "(unborn)".into());

        self.entries = parse_porcelain_status(
            &self
                .host
                .git(&root, &["status", "--porcelain=v1", "-uall"])
                .ok()
                .filter(|o| o.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default(),
        );

        self.commits = parse_git_log(
            &self
                .host
                .git(&root, &["log", "-n", "12", "--pretty=format:%h\t%an\t%s"])
                .ok()
                .filter(|o| o.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default(),
        );
    }
}

fn parse_porcelain_status(output: &str) -> Vec<ScmEntry> {
    output
        .lines()
        .filter_map(|line| {
            let mut chars = line.chars();
            let index_status = chars.next()?;
            let worktree_status = chars.next()?;
            let _space = chars.next()?;
            let raw_path = chars.as_str();
            let path = raw_path
                .split_once(" -> ")
                .map_or(raw_path, |(_, to)| to)
                .trim()
                .to_owned();
            if path.is_empty() {
                return None;
            }
            Some(ScmEntry {
                path,
                index_status,
                worktree_status,
            })
        })
        .collect()
}

fn parse_git_log(output: &str) -> Vec<CommitSummary> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let short_hash = parts.next()?.trim().to_owned();
            let author = parts.next()?.trim().to_owned();
            let subject = parts.next()?.trim().to_owned();
            if short_hash.is_empty() {
                return None;
            }
            Some(CommitSummary {
                short_hash,
                subject,
                author,
            })
        })
        .collect()
}

impl Render for ScmPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(if self.branch.is_empty() {
                        "Source Control".to_string()
                    } else {
                        format!("Git · {}", self.branch)
                    }),
            )
            .child(
                div()
                    .id("scm-refresh")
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

        let commit_box = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.commit_input)),
            )
            .child(
                div()
                    .id("scm-commit-btn")
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .text_xs()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            let msg = this.commit_input.read(cx).value().to_string();
                            if let Err(err) = this.commit(&msg, window, cx) {
                                this.status_message = Some(format!("{err}"));
                                cx.notify();
                            }
                        }),
                    )
                    .child("Commit"),
            );

        let mut changes = div().flex().flex_col().gap_0p5().p_2();
        if self.entries.is_empty() {
            changes = changes.child(div().text_xs().text_color(theme.muted_foreground).child(
                if self.repo_root.is_some() {
                    "Working tree clean"
                } else {
                    "No Git repository in current directory"
                },
            ));
        } else {
            for (idx, entry) in self.entries.iter().enumerate() {
                let path_for_diff = entry.path.clone();
                let path_for_toggle = entry.path.clone();
                let staged = entry.is_staged() && !entry.is_unstaged();
                let badge = format!("{}{}", entry.index_status, entry.worktree_status);
                changes = changes.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "scm-row-{idx}"
                        ))))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .py_0p5()
                        .text_xs()
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "scm-open-{idx}"
                                ))))
                                .flex_1()
                                .min_w_0()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        let (orig, modif) =
                                            this.load_diff_pair(&path_for_diff, staged);
                                        if let Some(handler) = this.on_open_diff.clone() {
                                            handler(
                                                path_for_diff.clone(),
                                                staged,
                                                orig,
                                                modif,
                                                window,
                                                cx,
                                            );
                                        }
                                    }),
                                )
                                .child(format!("[{badge}] {}", entry.path)),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "scm-stage-{idx}"
                                ))))
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        let res = if staged {
                                            this.unstage_path(&path_for_toggle, cx)
                                        } else {
                                            this.stage_path(&path_for_toggle, cx)
                                        };
                                        if let Err(err) = res {
                                            this.status_message = Some(format!("{err}"));
                                            cx.notify();
                                        }
                                    }),
                                )
                                .child(if staged { "-" } else { "+" }),
                        ),
                );
            }
        }

        let mut history = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child("Recent Commits"),
            );
        for commit in &self.commits {
            history = history.child(div().text_xs().text_color(theme.muted_foreground).child(
                format!(
                    "{} {} ({})",
                    commit.short_hash, commit.subject, commit.author
                ),
            ));
        }

        let mut root = div()
            .id("scm-panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(commit_box);

        if let Some(status) = &self.status_message {
            root = root.child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(theme.info)
                    .child(status.clone()),
            );
        }

        root.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(changes)
                .child(history),
        )
    }
}

/// Returns the current git branch for `cwd` through `Host::git`, if `cwd` lies
/// inside a repository.
pub(crate) fn probe_branch(host: &SharedHost, cwd: &Path) -> Option<String> {
    let root = host.repo_root(cwd).ok().flatten()?;
    host.git(&root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout_trimmed())
        .filter(|b| !b.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn scm_panel_stages_diffs_and_commits_via_host(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let dir = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        let root = dir.path().to_path_buf();
        assert!(host.git(&root, &["init"]).unwrap().success());
        assert!(
            host.git(&root, &["config", "user.email", "test@example.com"])
                .unwrap()
                .success()
        );
        assert!(
            host.git(&root, &["config", "user.name", "Lyrel Test"])
                .unwrap()
                .success()
        );
        host.write_file(&root.join("hello.rs"), b"fn hi() {}\n")
            .unwrap();

        let (panel, cx) =
            cx.add_window_view(|window, cx| ScmPanel::new(host.clone(), root.clone(), window, cx));

        panel.update_in(cx, |this, window, cx| {
            assert_eq!(this.entries().len(), 1);
            assert_eq!(this.entries()[0].path, "hello.rs");

            this.stage_path("hello.rs", cx).unwrap();
            assert!(this.entries()[0].is_staged());

            let (_orig, modif) = this.load_diff_pair("hello.rs", true);
            assert_eq!(modif.as_deref(), Some("fn hi() {}\n"));

            this.commit("Initial test commit", window, cx).unwrap();
            assert!(this.entries().is_empty());
            assert_eq!(this.commits().len(), 1);
            assert_eq!(this.commits()[0].subject, "Initial test commit");
        });
    }
}
