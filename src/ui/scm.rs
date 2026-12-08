//! Host-routed Git / Source Control panel for Next workspaces.
//!
//! Runs every git query (`status`, `for-each-ref`, `diff`, `log`, `add`,
//! `checkout`, `clean`, `commit`, `fetch`, `pull`, `push`) off the GPUI UI
//! thread through [`SharedHost`] and `lyrel_foundation::core::git`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, BorderStyle, Bounds, ClipboardItem, Context, Corners, Edges,
    ElementId, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, canvas, div, fill, point, prelude::*, px, quad,
};
use lyrel_foundation::core::git::diff::FileStatus;
use lyrel_foundation::core::git::log::{
    Commit, CommitFile, CommitPage, Edge, GraphRow, GraphScope, Lane, RefDeco, RefKind,
    commit_files, load_commit, load_page, local_branches,
};
use lyrel_foundation::core::git::ops::{GitOp, PullMode, run_op};
use lyrel_foundation::core::git::status::{
    DecoStatus, EntryKind, HeadState, RepoPath, StatusEntry, StatusIndex, StatusProbe,
    WorkingTreeStatus, probe_status,
};
use lyrel_foundation::host::SharedHost;
use lyrel_ui_base::dialog::confirm_answers;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};
use lyrel_ui_base::presets::{ActiveLanes, LANE_SLOTS, Lanes};

use crate::ui::block_diff::{DiffBlockViewState, DiffFileEntry};

/// Callback invoked when the user clicks a changed file in SCM to inspect its
/// diff in the workspace canvas (`path`, `staged`, `original`, `modified`).
pub(crate) type OpenDiffHandler =
    Arc<dyn Fn(String, bool, Option<String>, Option<String>, &mut Window, &mut App) + Send + Sync>;

/// Rich additive callback allowing `app.rs` to receive a prebuilt multi-file or
/// binary/non-text [`DiffBlockViewState`] directly for `BlockView::Diff`.
pub(crate) type OpenDiffStateHandler =
    Arc<dyn Fn(DiffBlockViewState, &mut Window, &mut App) + Send + Sync>;

const INITIAL_GRAPH_COMMITS: usize = 50;
const GRAPH_PAGE_STEP: usize = 50;
const MAX_DIFF_BLOB_BYTES: u64 = 12 * 1024 * 1024;

const GRAPH_ROW_H: f32 = 26.0;
const GRAPH_LANE_W: f32 = 11.0;
const GRAPH_PAD_L: f32 = 5.0;
const GRAPH_PAD_R: f32 = 6.0;
const GRAPH_DOT_R: f32 = 3.2;
const GRAPH_LINE_W: f32 = 1.2;
const GRAPH_RING_W: f32 = 1.3;
const GRAPH_MAX_VISIBLE_LANES: usize = LANE_SLOTS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScmEntry {
    pub(crate) path: String,
    pub(crate) index_status: char,
    pub(crate) worktree_status: char,
}

impl ScmEntry {
    pub(crate) fn is_conflicted(&self) -> bool {
        self.index_status == 'U'
            || self.worktree_status == 'U'
            || (self.index_status == 'A' && self.worktree_status == 'A')
            || (self.index_status == 'D' && self.worktree_status == 'D')
    }

    pub(crate) fn is_untracked(&self) -> bool {
        self.index_status == '?'
    }

    pub(crate) fn is_staged(&self) -> bool {
        !self.is_conflicted() && self.index_status != ' ' && self.index_status != '?'
    }

    #[allow(dead_code)]
    pub(crate) fn is_unstaged(&self) -> bool {
        !self.is_conflicted() && (self.worktree_status != ' ' || self.index_status == '?')
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommitSummary {
    pub(crate) short_hash: String,
    pub(crate) subject: String,
    pub(crate) author: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScmChangesViewMode {
    Flat,
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeGroupKind {
    Merge,
    Staged,
    Changes,
    Untracked,
}

#[derive(Clone, Debug)]
struct CommitDetailState {
    commit: Commit,
    files: Vec<CommitFile>,
    loading_files: bool,
}

#[derive(Clone)]
struct ScmSnapshotPayload {
    repo_root: Option<PathBuf>,
    head: HeadState,
    branch: String,
    upstream: Option<String>,
    ahead_behind: Option<(u32, u32)>,
    prefilled_message: Option<String>,
    branches: Vec<String>,
    entries: Vec<ScmEntry>,
    raw_entries: Vec<StatusEntry>,
    status_index: Option<Arc<StatusIndex>>,
    status_by_path: BTreeMap<String, char>,
    added_lines: usize,
    removed_lines: usize,
    commits: Vec<CommitSummary>,
    commit_page: Option<Arc<CommitPage>>,
    worktrees: Vec<(String, PathBuf)>,
}

impl Default for ScmSnapshotPayload {
    fn default() -> Self {
        Self {
            repo_root: None,
            head: HeadState::Unborn {
                branch: String::new(),
            },
            branch: String::new(),
            upstream: None,
            ahead_behind: None,
            prefilled_message: None,
            branches: Vec::new(),
            entries: Vec::new(),
            raw_entries: Vec::new(),
            status_index: None,
            status_by_path: BTreeMap::new(),
            added_lines: 0,
            removed_lines: 0,
            commits: Vec::new(),
            commit_page: None,
            worktrees: Vec::new(),
        }
    }
}

/// Interactive Git / SCM panel bound to one [`SharedHost`] and repository root.
pub(crate) struct ScmPanel {
    host: SharedHost,
    cwd: PathBuf,
    repo_root: Option<PathBuf>,
    head: HeadState,
    branch: String,
    upstream: Option<String>,
    ahead_behind: Option<(u32, u32)>,
    branches: Vec<String>,
    added_lines: usize,
    removed_lines: usize,
    entries: Vec<ScmEntry>,
    raw_entries: Vec<StatusEntry>,
    status_index: Option<Arc<StatusIndex>>,
    status_by_path_map: BTreeMap<String, char>,
    commits: Vec<CommitSummary>,
    commit_page: Option<Arc<CommitPage>>,
    graph_scope: GraphScope,
    graph_requested: usize,
    graph_open: bool,
    graph_loading_more: bool,
    show_history: bool,
    graph_filter_visible: bool,
    worktrees: Vec<(String, PathBuf)>,
    view_mode: ScmChangesViewMode,
    collapsed_dirs: BTreeSet<String>,
    branch_picker_open: bool,
    branch_create_mode: bool,
    commit_input: Entity<InputState>,
    filter_input: Entity<InputState>,
    branch_filter_input: Entity<InputState>,
    new_branch_input: Entity<InputState>,
    graph_filter_input: Entity<InputState>,
    _filter_sub: Subscription,
    _commit_sub: Subscription,
    _branch_filter_sub: Subscription,
    _new_branch_sub: Subscription,
    _graph_filter_sub: Subscription,
    drafts_by_repo: HashMap<PathBuf, String>,
    amend_mode: bool,
    merge_collapsed: bool,
    staged_collapsed: bool,
    changes_collapsed: bool,
    untracked_collapsed: bool,
    selected_path: Option<String>,
    selected_commit: Option<CommitDetailState>,
    status_message: Option<String>,
    refresh_gen: u64,
    detail_gen: u64,
    busy_network: bool,
    busy_commit: bool,
    on_open_diff: Option<OpenDiffHandler>,
    on_open_diff_state: Option<OpenDiffStateHandler>,
}

#[allow(dead_code)]
impl ScmPanel {
    pub(crate) fn new(
        host: SharedHost,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let commit_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::ScmCommitPlaceholder)));
        let filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::ScmFilterChanges)));
        let branch_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(L10nKey::ScmGraphFilterPlaceholder))
        });
        let new_branch_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if is_zh() {
                "新分支名称…"
            } else {
                "New branch name…"
            })
        });
        let graph_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(L10nKey::ScmGraphFilterPlaceholder))
        });

        let filter_sub = cx.subscribe(&filter_input, |_this, _, ev, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let branch_filter_sub = cx.subscribe(&branch_filter_input, |_this, _, ev, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let graph_filter_sub = cx.subscribe(&graph_filter_input, |_this, _, ev, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let new_branch_sub =
            cx.subscribe_in(&new_branch_input, window, |this, inp, ev, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    let name = inp.read(cx).value().trim().to_string();
                    if !name.is_empty() {
                        this.spawn_create_branch(name, window, cx);
                    }
                }
            });
        let commit_sub = cx.subscribe_in(
            &commit_input,
            window,
            |this, inp, ev, window, cx| match ev {
                InputEvent::Change => {
                    let val = inp.read(cx).value().to_string();
                    let key = this.repo_root.clone().unwrap_or_else(|| this.cwd.clone());
                    if val.is_empty() {
                        this.drafts_by_repo.remove(&key);
                    } else {
                        this.drafts_by_repo.insert(key, val);
                    }
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: true, ..
                } => {
                    this.commit_now(window, cx);
                }
                _ => {}
            },
        );

        let mut panel = Self {
            host,
            cwd,
            repo_root: None,
            head: HeadState::Unborn {
                branch: String::new(),
            },
            branch: String::new(),
            upstream: None,
            ahead_behind: None,
            branches: Vec::new(),
            added_lines: 0,
            removed_lines: 0,
            entries: Vec::new(),
            raw_entries: Vec::new(),
            status_index: None,
            status_by_path_map: BTreeMap::new(),
            commits: Vec::new(),
            commit_page: None,
            graph_scope: GraphScope::HeadAndUpstream,
            graph_requested: INITIAL_GRAPH_COMMITS,
            graph_open: true,
            graph_loading_more: false,
            show_history: false,
            graph_filter_visible: false,
            worktrees: Vec::new(),
            view_mode: ScmChangesViewMode::Flat,
            collapsed_dirs: BTreeSet::new(),
            branch_picker_open: false,
            branch_create_mode: false,
            commit_input,
            filter_input,
            branch_filter_input,
            new_branch_input,
            graph_filter_input,
            _filter_sub: filter_sub,
            _commit_sub: commit_sub,
            _branch_filter_sub: branch_filter_sub,
            _new_branch_sub: new_branch_sub,
            _graph_filter_sub: graph_filter_sub,
            drafts_by_repo: HashMap::new(),
            amend_mode: false,
            merge_collapsed: false,
            staged_collapsed: false,
            changes_collapsed: false,
            untracked_collapsed: false,
            selected_path: None,
            selected_commit: None,
            status_message: None,
            refresh_gen: 0,
            detail_gen: 0,
            busy_network: false,
            busy_commit: false,
            on_open_diff: None,
            on_open_diff_state: None,
        };

        #[cfg(test)]
        panel.reload_sync();
        #[cfg(not(test))]
        panel.refresh(cx);

        panel
    }

    pub(crate) fn total_changes(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn worktrees(&self) -> &[(String, PathBuf)] {
        &self.worktrees
    }

    pub(crate) fn set_open_diff_handler(&mut self, handler: OpenDiffHandler) {
        self.on_open_diff = Some(handler);
    }

    pub(crate) fn set_open_diff_state_handler(&mut self, handler: OpenDiffStateHandler) {
        self.on_open_diff_state = Some(handler);
    }

    pub(crate) fn branch(&self) -> &str {
        &self.branch
    }

    pub(crate) fn branches(&self) -> &[String] {
        &self.branches
    }

    pub(crate) fn upstream(&self) -> Option<&str> {
        self.upstream.as_deref()
    }

    pub(crate) fn ahead_behind(&self) -> Option<(u32, u32)> {
        self.ahead_behind
    }

    pub(crate) fn repo_root(&self) -> Option<&Path> {
        self.repo_root.as_deref()
    }

    /// Returns a repo-relative Git status badge map (`'M'`, `'A'`, `'D'`, `'U'`, `'R'`, `'C'`)
    /// so `FileTreePanel` can render Git decorations and colors.
    pub(crate) fn status_by_path(&self) -> BTreeMap<String, char> {
        self.status_by_path_map.clone()
    }

    pub(crate) fn status_index(&self) -> Option<Arc<StatusIndex>> {
        self.status_index.clone()
    }

    pub(crate) fn repo_name(&self) -> Option<String> {
        self.repo_root
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
    }

    pub(crate) fn diff_counts(&self) -> (usize, usize) {
        (self.added_lines, self.removed_lines)
    }

    pub(crate) fn entries(&self) -> &[ScmEntry] {
        &self.entries
    }

    pub(crate) fn commits(&self) -> &[CommitSummary] {
        &self.commits
    }

    pub(crate) fn set_host(&mut self, host: SharedHost, cx: &mut Context<Self>) {
        self.host = host;
        self.selected_commit = None;
        self.refresh(cx);
    }

    pub(crate) fn set_cwd(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        if self.cwd != cwd {
            let current_val = self.commit_input.read(cx).value().to_string();
            let old_key = self.repo_root.clone().unwrap_or_else(|| self.cwd.clone());
            if current_val.is_empty() {
                self.drafts_by_repo.remove(&old_key);
            } else {
                self.drafts_by_repo.insert(old_key, current_val);
            }
            self.cwd = cwd;
            self.selected_commit = None;
            self.amend_mode = false;
            self.graph_requested = INITIAL_GRAPH_COMMITS;
            self.refresh(cx);
        }
    }

    /// Schedules an asynchronous `SharedHost` SCM refresh via `cx.background_executor()`,
    /// dropping stale results with `self.refresh_gen`.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_gen = self.refresh_gen.wrapping_add(1);
        let generation = self.refresh_gen;
        let host = self.host.clone();
        let cwd = self.cwd.clone();
        let scope = self.graph_scope.clone();
        let requested = self.graph_requested;
        let task = cx
            .background_executor()
            .spawn(async move { collect_scm_snapshot(&host, &cwd, &scope, requested) });

        cx.spawn(async move |weak, cx| {
            let payload = task.await;
            let _ = weak.update(cx, |this, cx| {
                if this.refresh_gen != generation {
                    return;
                }
                this.graph_loading_more = false;
                this.apply_snapshot(payload);
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_after_sync_call(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.reload_sync();
            cx.notify();
        }
        #[cfg(not(test))]
        {
            self.refresh(cx);
        }
    }

    /// Synchronous snapshot helper preserved for unit tests.
    pub(crate) fn reload_sync(&mut self) {
        let host = self.host.clone();
        let cwd = self.cwd.clone();
        let scope = self.graph_scope.clone();
        let requested = self.graph_requested;
        let payload =
            crate::ui::off_ui_thread(move || collect_scm_snapshot(&host, &cwd, &scope, requested));
        self.apply_snapshot(payload);
    }

    fn apply_snapshot(&mut self, payload: ScmSnapshotPayload) {
        self.repo_root = payload.repo_root;
        self.head = payload.head;
        self.branch = payload.branch;
        self.upstream = payload.upstream;
        self.ahead_behind = payload.ahead_behind;
        self.branches = payload.branches;
        self.entries = payload.entries;
        self.raw_entries = payload.raw_entries;
        self.status_index = payload.status_index;
        self.status_by_path_map = payload.status_by_path;
        self.added_lines = payload.added_lines;
        self.removed_lines = payload.removed_lines;
        self.commits = payload.commits;
        self.commit_page = payload.commit_page;
        self.worktrees = payload.worktrees;

        if let Some(root) = self.repo_root.as_ref()
            && !self.drafts_by_repo.contains_key(root)
            && let Some(prefill) = payload.prefilled_message
            && !prefill.trim().is_empty()
        {
            self.drafts_by_repo
                .insert(root.clone(), prefill.trim().to_string());
        }
    }

    // ── Action Helpers Exposed for `src/ui/app.rs` (`Scm*` actions) ─────────

    /// `ScmCommit`: commits staged changes (or smart-stages all when nothing is staged).
    /// Preserves the commit message input if git commit fails (e.g. hook error).
    pub(crate) fn commit_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy_commit {
            return;
        }
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let message = self.commit_input.read(cx).value().to_string();
        let trimmed = message.trim().to_string();
        if trimmed.is_empty() && !self.amend_mode {
            self.status_message = Some(if is_zh() {
                "请输入提交说明".into()
            } else {
                "Commit message is required".into()
            });
            cx.notify();
            return;
        }

        let staged_count = self.entries.iter().filter(|e| e.is_staged()).count();
        let amend = self.amend_mode;
        let need_stage_all = staged_count == 0 && !amend && !self.entries.is_empty();
        let host = self.host.clone();
        let head = self.head.clone();
        self.busy_commit = true;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            if need_stage_all {
                run_op(&*host, &root, &GitOp::StageAll, &head)
                    .map_err(|e| anyhow::anyhow!("{}", e.detail))?;
            }
            let op = GitOp::Commit {
                message: trimmed.clone(),
                amend,
                signoff: false,
                no_verify: false,
                all: false,
            };
            run_op(&*host, &root, &op, &head).map_err(|e| anyhow::anyhow!("{}", e.detail))?;
            Ok::<(PathBuf, String, bool), anyhow::Error>((root, trimmed, amend))
        });

        let input_entity = self.commit_input.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let outcome = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.busy_commit = false;
                match outcome {
                    Ok((repo, summary, was_amend)) => {
                        this.amend_mode = false;
                        this.drafts_by_repo.remove(&repo);
                        input_entity.update(cx, |inp, cx| {
                            inp.set_value(String::new(), window, cx);
                        });
                        this.status_message = Some(if was_amend {
                            if is_zh() {
                                format!("已修正提交：{summary}")
                            } else {
                                format!("Amended commit: {summary}")
                            }
                        } else if is_zh() {
                            format!("已提交：{summary}")
                        } else {
                            format!("Committed: {summary}")
                        });
                        this.refresh(cx);
                    }
                    Err(err) => {
                        // Never clear `commit_input` on failure so pre-commit hook errors keep user draft intact.
                        this.status_message = Some(format!("{err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// `ScmCommitAmend`: toggles Amend mode and pre-populates `HEAD`'s commit message
    /// when the commit box is currently empty.
    pub(crate) fn toggle_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.amend_mode = !self.amend_mode;
        if self.amend_mode {
            let current = self.commit_input.read(cx).value().trim().to_string();
            if current.is_empty() {
                if let Some(head_commit) = self.commit_page.as_ref().and_then(|p| p.commits.first())
                {
                    let msg = format_commit_full_message(head_commit);
                    let key = self.repo_root.clone().unwrap_or_else(|| self.cwd.clone());
                    self.drafts_by_repo.insert(key, msg.clone());
                    self.commit_input.update(cx, |inp, cx| {
                        inp.set_value(msg, window, cx);
                    });
                } else if let Some(root) = self.repo_root.clone() {
                    let host = self.host.clone();
                    let input_entity = self.commit_input.clone();
                    let task = cx
                        .background_executor()
                        .spawn(async move { load_commit(&*host, &root, "HEAD") });
                    cx.spawn_in(window, async move |weak, cx| {
                        if let Some(commit) = task.await {
                            let _ = weak.update_in(cx, |this, window, cx| {
                                if this.amend_mode
                                    && input_entity.read(cx).value().trim().is_empty()
                                {
                                    let msg = format_commit_full_message(&commit);
                                    let key =
                                        this.repo_root.clone().unwrap_or_else(|| this.cwd.clone());
                                    this.drafts_by_repo.insert(key, msg.clone());
                                    input_entity.update(cx, |inp, cx| {
                                        inp.set_value(msg, window, cx);
                                    });
                                }
                            });
                        }
                    })
                    .detach();
                }
            }
        }
        cx.notify();
    }

    /// `ScmDiscardAll`: prompts for confirmation and discards both tracked changes
    /// (`git checkout --`) and untracked files (`git clean -fd` / `SharedHost::remove`).
    pub(crate) fn discard_all_confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let tracked: Vec<RepoPath> = self
            .raw_entries
            .iter()
            .filter(|e| !e.is_untracked() && (e.is_unstaged() || e.is_conflicted()))
            .map(|e| e.path.clone())
            .collect();
        let untracked: Vec<RepoPath> = self
            .raw_entries
            .iter()
            .filter(|e| e.is_untracked())
            .map(|e| e.path.clone())
            .collect();

        if tracked.is_empty() && untracked.is_empty() {
            return;
        }

        let total = tracked.len() + untracked.len();
        let msg = if is_zh() {
            format!("确认放弃 {total} 个文件的更改？")
        } else {
            format!("Discard changes in {total} files?")
        };
        let detail = if is_zh() {
            "此操作不可撤销。"
        } else {
            "This action cannot be undone."
        };
        let buttons = confirm_answers(t(L10nKey::ScmDiscardAll), t(L10nKey::Cancel));
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            &msg,
            Some(detail),
            &buttons,
            cx,
        );
        let host = self.host.clone();
        let head = self.head.clone();

        cx.spawn(async move |weak, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let Some(bg) = weak
                .upgrade()
                .map(|_| (host, root, head, tracked, untracked))
            else {
                return;
            };
            let (host, root, head, tracked, untracked) = bg;
            let res = cx
                .background_executor()
                .spawn(
                    async move { discard_paths_on_host(&host, &root, &head, &tracked, &untracked) },
                )
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Err(err) = res {
                    this.status_message = Some(format!("{err}"));
                } else {
                    this.status_message = Some(if is_zh() {
                        "已放弃所有未暂存更改".into()
                    } else {
                        "Discarded all working tree changes".into()
                    });
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    /// `ScmSync`: asynchronously pulls (`--ff-only`) then pushes to upstream.
    pub(crate) fn sync_remote(&mut self, cx: &mut Context<Self>) {
        if self.busy_network {
            return;
        }
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let host = self.host.clone();
        let head = self.head.clone();
        let branch_name = self.branch.clone();
        let has_upstream = self.upstream.is_some();
        let upstream_ref = self.upstream.clone();

        self.busy_network = true;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            if has_upstream {
                run_op(
                    &*host,
                    &root,
                    &GitOp::Pull {
                        mode: PullMode::FfOnly,
                    },
                    &head,
                )
                .map_err(|e| anyhow::anyhow!("{}", e.detail))?;
            } else {
                let _ = run_op(
                    &*host,
                    &root,
                    &GitOp::Fetch {
                        remote: None,
                        prune: true,
                    },
                    &head,
                );
            }
            let (remote, remote_branch) = upstream_ref
                .as_deref()
                .and_then(|u| u.split_once('/'))
                .map(|(r, b)| (r.to_string(), b.to_string()))
                .unwrap_or_else(|| ("origin".to_string(), branch_name.clone()));
            if !remote_branch.is_empty() && !remote_branch.starts_with('(') {
                run_op(
                    &*host,
                    &root,
                    &GitOp::Push {
                        remote,
                        branch: remote_branch,
                        set_upstream: !has_upstream,
                        force_with_lease: false,
                    },
                    &head,
                )
                .map_err(|e| anyhow::anyhow!("{}", e.detail))?;
            }
            Ok::<(), anyhow::Error>(())
        });

        cx.spawn(async move |weak, cx| {
            let res = task.await;
            let _ = weak.update(cx, |this, cx| {
                this.busy_network = false;
                match res {
                    Ok(()) => {
                        this.status_message = Some(if is_zh() {
                            "远端同步完成".into()
                        } else {
                            "Synced with remote".into()
                        });
                    }
                    Err(err) => {
                        this.status_message = Some(format!("{err}"));
                    }
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    /// `ScmToggleGraph`: toggles the multi-lane commit graph section.
    pub(crate) fn toggle_graph(&mut self, cx: &mut Context<Self>) {
        if self.show_history {
            self.show_history = false;
            self.graph_open = true;
        } else {
            self.graph_open = !self.graph_open;
        }
        cx.notify();
    }

    /// `ScmCheckoutBranch`: opens the inline branch switcher and focuses its filter input.
    pub(crate) fn focus_branch_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_picker_open = true;
        self.branch_create_mode = false;
        self.branch_filter_input.update(cx, |inp, cx| {
            inp.set_value(String::new(), window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    /// `ScmCreateBranch`: opens the inline branch switcher in `+ New Branch` mode.
    pub(crate) fn start_create_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_picker_open = true;
        self.branch_create_mode = true;
        self.new_branch_input.update(cx, |inp, cx| {
            inp.set_value(String::new(), window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    // ── Synchronous Result-Returning Operations (Preserved for `app.rs` & Tests) ──

    pub(crate) fn checkout_branch(
        &mut self,
        branch: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        let name = branch.to_string();
        crate::ui::off_ui_thread(move || {
            run_op(&*host, &root, &GitOp::CheckoutBranch { name }, &head)
                .map_err(|e| anyhow::anyhow!("{}", e.detail))
        })?;
        self.branch_picker_open = false;
        self.status_message = Some(if is_zh() {
            format!("已切换到分支 {branch}")
        } else {
            format!("Switched to {branch}")
        });
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn create_branch(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        let branch_name = name.trim().to_string();
        crate::ui::off_ui_thread(move || {
            run_op(
                &*host,
                &root,
                &GitOp::CreateBranch {
                    name: branch_name,
                    start: None,
                    checkout: true,
                },
                &head,
            )
            .map_err(|e| anyhow::anyhow!("{}", e.detail))
        })?;
        self.branch_picker_open = false;
        self.branch_create_mode = false;
        self.status_message = Some(if is_zh() {
            format!("已创建并切换到分支 {name}")
        } else {
            format!("Created and switched to {name}")
        });
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn fetch(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        crate::ui::off_ui_thread(move || {
            run_op(
                &*host,
                &root,
                &GitOp::Fetch {
                    remote: None,
                    prune: true,
                },
                &head,
            )
            .map_err(|e| anyhow::anyhow!("{}", e.detail))
        })?;
        self.status_message = Some(t(L10nKey::ScmFetch).to_string());
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn stage_all(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        crate::ui::off_ui_thread(move || {
            run_op(&*host, &root, &GitOp::StageAll, &head)
                .map_err(|e| anyhow::anyhow!("{}", e.detail))
        })?;
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn unstage_all(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        let _ = crate::ui::off_ui_thread(move || run_op(&*host, &root, &GitOp::UnstageAll, &head));
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn discard_path(
        &mut self,
        path: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        let is_untracked = self
            .entries
            .iter()
            .find(|e| e.path == path)
            .is_some_and(ScmEntry::is_untracked);
        let rp = RepoPath::from_bytes(path.as_bytes());
        crate::ui::off_ui_thread(move || {
            if is_untracked {
                discard_paths_on_host(&host, &root, &head, &[], &[rp])
            } else {
                discard_paths_on_host(&host, &root, &head, std::slice::from_ref(&rp), &[])
                    .or_else(|_| discard_paths_on_host(&host, &root, &head, &[], &[rp]))
            }
        })?;
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn push(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let out = crate::ui::off_ui_thread(move || host.git(&root, &["push"]))?;
        if !out.success() {
            anyhow::bail!("git push failed: {}", out.stderr_trimmed());
        }
        self.status_message = Some(if is_zh() {
            "推送成功".into()
        } else {
            "Pushed successfully".into()
        });
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn pull(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let out = crate::ui::off_ui_thread(move || host.git(&root, &["pull", "--ff-only"]))?;
        if !out.success() {
            anyhow::bail!("git pull failed: {}", out.stderr_trimmed());
        }
        self.status_message = Some(if is_zh() {
            "拉取成功".into()
        } else {
            "Pulled successfully".into()
        });
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn stage_path(&mut self, path: &str, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        let rp = RepoPath::from_bytes(path.as_bytes());
        crate::ui::off_ui_thread(move || {
            run_op(&*host, &root, &GitOp::Stage { paths: vec![rp] }, &head)
                .map_err(|e| anyhow::anyhow!("{}", e.detail))
        })?;
        self.status_message = Some(format!("Staged {path}"));
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn unstage_path(
        &mut self,
        path: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let root = self.require_repo_root()?;
        let host = self.host.clone();
        let head = self.head.clone();
        let rp = RepoPath::from_bytes(path.as_bytes());
        crate::ui::off_ui_thread(move || {
            run_op(&*host, &root, &GitOp::Unstage { paths: vec![rp] }, &head)
                .map_err(|e| anyhow::anyhow!("{}", e.detail))
        })?;
        self.status_message = Some(format!("Unstaged {path}"));
        self.refresh_after_sync_call(cx);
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
        let host = self.host.clone();
        let head = self.head.clone();
        let msg_owned = trimmed.to_string();
        let repo_key = root.clone();
        crate::ui::off_ui_thread(move || {
            run_op(
                &*host,
                &root,
                &GitOp::Commit {
                    message: msg_owned,
                    amend: false,
                    signoff: false,
                    no_verify: false,
                    all: false,
                },
                &head,
            )
            .map_err(|e| anyhow::anyhow!("{}", e.detail))
        })?;
        // Only clear commit input AFTER commit succeeds.
        self.drafts_by_repo.remove(&repo_key);
        self.commit_input.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        self.status_message = Some(format!("Committed: {trimmed}"));
        self.refresh_after_sync_call(cx);
        Ok(())
    }

    pub(crate) fn commit_smart(
        &mut self,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let staged_count = self.entries.iter().filter(|e| e.is_staged()).count();
        if staged_count == 0 && !self.amend_mode {
            self.stage_all(cx)?;
        }
        if self.amend_mode {
            let trimmed = message.trim().to_string();
            let root = self.require_repo_root()?;
            let repo_key = root.clone();
            let host = self.host.clone();
            let head = self.head.clone();
            crate::ui::off_ui_thread(move || {
                run_op(
                    &*host,
                    &root,
                    &GitOp::Commit {
                        message: trimmed,
                        amend: true,
                        signoff: false,
                        no_verify: false,
                        all: false,
                    },
                    &head,
                )
                .map_err(|e| anyhow::anyhow!("{}", e.detail))
            })?;
            self.amend_mode = false;
            self.drafts_by_repo.remove(&repo_key);
            self.commit_input.update(cx, |input, cx| {
                input.set_value(String::new(), window, cx);
            });
            self.status_message = Some(if is_zh() {
                "已追加修改上次提交".into()
            } else {
                "Amended previous commit".into()
            });
            self.refresh_after_sync_call(cx);
            return Ok(());
        }
        self.commit(message, window, cx)
    }

    pub(crate) fn load_diff_pair(
        &self,
        rel_path: &str,
        staged: bool,
    ) -> (Option<String>, Option<String>) {
        let Some(root) = self.repo_root.clone() else {
            return (None, None);
        };
        let host = self.host.clone();
        let rel = rel_path.to_string();
        crate::ui::off_ui_thread(move || {
            let (old_bytes, new_bytes) = load_working_diff_bytes(&host, &root, &rel, None, staged);
            (
                old_bytes.map(|b| String::from_utf8_lossy(&b).into_owned()),
                new_bytes.map(|b| String::from_utf8_lossy(&b).into_owned()),
            )
        })
    }

    /// Loads old/new text across **ALL** changed files in `hash` (fixing the old
    /// `.lines().next()` bug that discarded every file after the first).
    pub(crate) fn load_commit_diff(&self, hash: &str) -> (String, String) {
        let Some(root) = self.repo_root.clone() else {
            return (String::new(), String::new());
        };
        let host = self.host.clone();
        let rev = hash.to_string();
        crate::ui::off_ui_thread(move || {
            let entries = load_all_commit_diff_entries(&host, &root, &rev, None);
            if entries.len() == 1 {
                let only = &entries[0];
                return (only.original_text.clone(), only.modified_text.clone());
            }
            let mut all_old = String::new();
            let mut all_new = String::new();
            for entry in &entries {
                if !all_old.is_empty() || !all_new.is_empty() {
                    all_old.push('\n');
                    all_new.push('\n');
                }
                let banner = format!("// ── {} ({}) ──\n", entry.file_path, entry.status_badge);
                all_old.push_str(&banner);
                all_old.push_str(&entry.original_text);
                all_new.push_str(&banner);
                all_new.push_str(&entry.modified_text);
            }
            (all_old, all_new)
        })
    }

    fn require_repo_root(&self) -> anyhow::Result<PathBuf> {
        self.repo_root
            .clone()
            .ok_or_else(|| anyhow::anyhow!("not inside a git repository"))
    }

    // ── Async UI Action Spawners (Zero UI Thread Blocking) ──────────────────

    fn spawn_git_op(&mut self, op: GitOp, success_note: Option<String>, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let host = self.host.clone();
        let head = self.head.clone();
        let is_net = op.is_network();
        if is_net {
            if self.busy_network {
                return;
            }
            self.busy_network = true;
            cx.notify();
        }
        let task = cx
            .background_executor()
            .spawn(async move { run_op(&*host, &root, &op, &head) });
        cx.spawn(async move |weak, cx| {
            let res = task.await;
            let _ = weak.update(cx, |this, cx| {
                if is_net {
                    this.busy_network = false;
                }
                match res {
                    Ok(_) => {
                        if let Some(msg) = success_note {
                            this.status_message = Some(msg);
                        }
                    }
                    Err(err) => {
                        this.status_message = Some(err.detail.to_string());
                    }
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn spawn_create_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let host = self.host.clone();
        let head = self.head.clone();
        let branch_name = name.trim().to_string();
        if branch_name.is_empty() {
            return;
        }
        let input_entity = self.new_branch_input.clone();
        let task = cx.background_executor().spawn(async move {
            run_op(
                &*host,
                &root,
                &GitOp::CreateBranch {
                    name: branch_name.clone(),
                    start: None,
                    checkout: true,
                },
                &head,
            )
            .map(|_| branch_name)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let res = task.await;
            let _ = weak.update_in(cx, |this, window, cx| match res {
                Ok(created) => {
                    this.branch_picker_open = false;
                    this.branch_create_mode = false;
                    input_entity.update(cx, |inp, cx| {
                        inp.set_value(String::new(), window, cx);
                    });
                    this.status_message = Some(if is_zh() {
                        format!("已创建并切换到分支 {created}")
                    } else {
                        format!("Created & checked out {created}")
                    });
                    this.refresh(cx);
                }
                Err(err) => {
                    this.status_message = Some(err.detail.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn spawn_discard_single(
        &mut self,
        path: String,
        is_untracked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let prompt_title = if is_untracked {
            if is_zh() {
                format!("确认删除未跟踪文件“{path}”？")
            } else {
                format!("Delete untracked file \"{path}\"?")
            }
        } else if is_zh() {
            format!("确认放弃“{path}”的更改？")
        } else {
            format!("Discard changes to \"{path}\"?")
        };
        let action_key = if is_untracked {
            L10nKey::Delete
        } else {
            L10nKey::ScmDiscard
        };
        let buttons = confirm_answers(t(action_key), t(L10nKey::Cancel));
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            &prompt_title,
            Some(if is_zh() {
                "此操作不可撤销。"
            } else {
                "This action cannot be undone."
            }),
            &buttons,
            cx,
        );
        let host = self.host.clone();
        let head = self.head.clone();
        cx.spawn(async move |weak, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let rp = RepoPath::from_bytes(path.as_bytes());
            let res = cx
                .background_executor()
                .spawn(async move {
                    if is_untracked {
                        discard_paths_on_host(&host, &root, &head, &[], &[rp])
                    } else {
                        discard_paths_on_host(&host, &root, &head, std::slice::from_ref(&rp), &[])
                    }
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Err(err) = res {
                    this.status_message = Some(format!("{err}"));
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn spawn_open_working_file_diff(
        &mut self,
        path: String,
        staged: bool,
        badge: char,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let orig_path = self
            .raw_entries
            .iter()
            .find(|e| e.path.as_str() == path)
            .and_then(|e| e.orig_path.as_ref().map(|p| p.text.clone()));
        let host = self.host.clone();
        let path_clone = path.clone();
        let root_clone = root.clone();
        let task = cx.background_executor().spawn(async move {
            let (old_bytes, new_bytes) = load_working_diff_bytes(
                &host,
                &root_clone,
                &path_clone,
                orig_path.as_deref(),
                staged,
            );
            let entry = DiffFileEntry::from_bytes(
                path_clone.clone(),
                orig_path,
                staged,
                badge,
                old_bytes.unwrap_or_default(),
                new_bytes.unwrap_or_default(),
            );
            DiffBlockViewState::from_files(root_clone, None, vec![entry], 0)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let state = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.deliver_diff_block(path, staged, state, window, cx);
            });
        })
        .detach();
    }

    fn open_commit_detail(&mut self, commit: Commit, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        self.detail_gen = self.detail_gen.wrapping_add(1);
        let generation = self.detail_gen;
        let oid = commit.oid.clone();
        self.selected_commit = Some(CommitDetailState {
            commit,
            files: Vec::new(),
            loading_files: true,
        });
        cx.notify();

        let host = self.host.clone();
        let task = cx
            .background_executor()
            .spawn(async move { commit_files(&*host, &root, &oid).unwrap_or_default() });
        cx.spawn(async move |weak, cx| {
            let files = task.await;
            let _ = weak.update(cx, |this, cx| {
                if this.detail_gen != generation {
                    return;
                }
                if let Some(detail) = this.selected_commit.as_mut() {
                    detail.files = files;
                    detail.loading_files = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn spawn_open_commit_diff(
        &mut self,
        commit: Commit,
        active_file_index: usize,
        known_files: Vec<CommitFile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let host = self.host.clone();
        let oid = commit.oid.clone();
        let short = commit.short().to_string();
        let summary = commit.summary.clone();
        let parent_oid = commit.parents.first().cloned();
        let files_hint = (!known_files.is_empty()).then_some(known_files);

        let task = cx.background_executor().spawn(async move {
            let entries = load_all_commit_diff_entries_with_parent(
                &host,
                &root,
                &oid,
                parent_oid.as_deref(),
                files_hint,
            );
            let title = format!("{short} · {summary}");
            let idx = active_file_index.min(entries.len().saturating_sub(1));
            DiffBlockViewState::from_files(root, Some(title), entries, idx)
        });

        cx.spawn_in(window, async move |weak, cx| {
            let state = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let key = state.file_path.clone();
                this.deliver_diff_block(key, true, state, window, cx);
            });
        })
        .detach();
    }

    fn deliver_diff_block(
        &self,
        key_path: String,
        staged: bool,
        state: DiffBlockViewState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(cb) = self.on_open_diff_state.as_ref() {
            cb(state, window, cx);
            return;
        }
        if let Some(cb) = self.on_open_diff.as_ref() {
            let orig = state.original_text.clone();
            let modif = state.modified_text.clone();
            cb(key_path, staged, Some(orig), Some(modif), window, cx);
        }
    }

    fn load_more_commits(&mut self, cx: &mut Context<Self>) {
        if self.graph_loading_more {
            return;
        }
        self.graph_loading_more = true;
        self.graph_requested = self.graph_requested.saturating_add(GRAPH_PAGE_STEP);
        self.refresh(cx);
    }

    // ── Sub-view Builders ───────────────────────────────────────────────────

    fn render_branch_picker_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = sidebar_hover_bg(cx);
        let filter_q = self
            .branch_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let filtered_branches: Vec<String> = self
            .branches
            .iter()
            .filter(|b| filter_q.is_empty() || b.to_ascii_lowercase().contains(&filter_q))
            .cloned()
            .collect();

        let mut list = v_flex()
            .id("scm-branch-picker-list")
            .max_h(px(176.))
            .overflow_y_scroll()
            .gap(px(1.));

        for (b_idx, br) in filtered_branches.into_iter().enumerate() {
            let is_cur = br == self.branch;
            let br_click = br.clone();
            list = list.child(
                h_flex()
                    .id(("scm-branch-opt", b_idx))
                    .flex_none()
                    .w_full()
                    .h(px(24.))
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(4.))
                    .items_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.branch_picker_open = false;
                            this.spawn_git_op(
                                GitOp::CheckoutBranch {
                                    name: br_click.clone(),
                                },
                                Some(if is_zh() {
                                    format!("已切换到分支 {br_click}")
                                } else {
                                    format!("Switched to {br_click}")
                                }),
                                cx,
                            );
                        }),
                    )
                    .child(
                        Icon::new(IconName::Check)
                            .size(px(11.))
                            .text_color(if is_cur {
                                theme.primary
                            } else {
                                theme.transparent
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(if is_cur { fg } else { muted })
                            .child(br),
                    ),
            );
        }

        let create_open = self.branch_create_mode;
        v_flex()
            .id("scm-branch-picker-card")
            .flex_none()
            .mx(px(10.))
            .mb(px(6.))
            .p(px(6.))
            .gap(px(5.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border.opacity(0.75))
            .bg(theme.popover)
            .child(
                h_flex()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.branch_filter_input).xsmall()),
                    )
                    .child(
                        Button::new("scm-toggle-new-branch")
                            .ghost()
                            .xsmall()
                            .label(format!("+ {}", t(L10nKey::ScmCreateBranch)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.branch_create_mode = !this.branch_create_mode;
                                if this.branch_create_mode {
                                    this.new_branch_input.update(cx, |inp, cx| {
                                        inp.focus(window, cx);
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("scm-close-branch-picker")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close).xsmall())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.branch_picker_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .when(create_open, |card| {
                card.child(
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.new_branch_input).xsmall()),
                        )
                        .child(
                            Button::new("scm-confirm-create-branch")
                                .primary()
                                .xsmall()
                                .label(if is_zh() { "创建" } else { "Create" })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let name =
                                        this.new_branch_input.read(cx).value().trim().to_string();
                                    if !name.is_empty() {
                                        this.spawn_create_branch(name, window, cx);
                                    }
                                })),
                        ),
                )
            })
            .child(list)
            .into_any_element()
    }

    fn render_commit_detail(
        &self,
        detail: &CommitDetailState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = sidebar_hover_bg(cx);

        let commit = detail.commit.clone();
        let sha_full = commit.oid.clone();
        let sha_short = commit.short().to_string();
        let date_text = format_commit_timestamp(commit.author.at.unix);
        let author_line = if commit.author.email.is_empty() {
            commit.author.name.clone()
        } else {
            format!("{} <{}>", commit.author.name, commit.author.email)
        };

        let commit_for_all = commit.clone();
        let files_for_all = detail.files.clone();
        let full_diff_label = if is_zh() {
            "查看完整提交差异"
        } else {
            "View Commit Diff"
        };

        let mut list = v_flex()
            .id("scm-commit-detail-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(10.))
            .py(px(6.))
            .gap(px(8.));

        // Metadata + full message card
        let sha_copy = sha_full.clone();
        list = list.child(
            v_flex()
                .flex_none()
                .w_full()
                .p(px(8.))
                .gap(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border.opacity(0.65))
                .bg(theme.secondary.opacity(0.35))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .child(
                                    Icon::empty()
                                        .path("icons/git-commit.svg")
                                        .size(px(12.))
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_size(px(11.5))
                                        .text_color(theme.primary)
                                        .child(sha_short),
                                ),
                        )
                        .child(
                            Button::new("scm-copy-commit-sha")
                                .ghost()
                                .xsmall()
                                .icon(Icon::empty().path("icons/copy.svg").size(px(11.)))
                                .label(t(L10nKey::ScmCopyCommitSha))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        sha_copy.clone(),
                                    ));
                                    this.status_message = Some(if is_zh() {
                                        "已复制提交 SHA".to_string()
                                    } else {
                                        "Copied commit SHA".to_string()
                                    });
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(commit.summary.clone()),
                )
                .when(!commit.body.trim().is_empty(), |card| {
                    card.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(fg.opacity(0.88))
                            .child(commit.body.trim().to_string()),
                    )
                })
                .child(
                    v_flex()
                        .gap(px(2.))
                        .pt(px(2.))
                        .border_t_1()
                        .border_color(theme.border.opacity(0.4))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(muted)
                                .truncate()
                                .child(author_line),
                        )
                        .child(div().text_size(px(10.5)).text_color(muted).child(date_text)),
                )
                .child(
                    Button::new("scm-open-full-commit-diff")
                        .outline()
                        .xsmall()
                        .w_full()
                        .label(format!("{full_diff_label} ({})", detail.files.len()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.spawn_open_commit_diff(
                                commit_for_all.clone(),
                                0,
                                files_for_all.clone(),
                                window,
                                cx,
                            );
                        })),
                ),
        );

        // Changed files header
        list = list.child(
            h_flex()
                .flex_none()
                .items_center()
                .justify_between()
                .px(px(2.))
                .text_size(px(11.5))
                .text_color(muted)
                .child(if is_zh() {
                    format!("变更文件 ({})", detail.files.len())
                } else {
                    format!("Changed Files ({})", detail.files.len())
                }),
        );

        if detail.loading_files {
            list = list.child(
                div()
                    .flex_none()
                    .px(px(4.))
                    .py(px(6.))
                    .text_size(px(11.5))
                    .text_color(muted)
                    .child(if is_zh() {
                        "正在读取提交文件…"
                    } else {
                        "Loading files…"
                    }),
            );
        } else {
            let all_files = detail.files.clone();
            for (f_idx, cf) in detail.files.iter().enumerate() {
                let status_ch = file_status_letter(cf.status);
                let status_col = status_letter_color(status_ch, &theme);
                let (fname, dir_part) = split_filename_and_dir(&cf.path);
                let commit_row = commit.clone();
                let files_snapshot = all_files.clone();
                let added = cf.added;
                let removed = cf.removed;
                let is_bin = cf.binary;
                let rename_note = cf.orig_path.clone();

                list = list.child(
                    h_flex()
                        .id(("scm-commit-file", f_idx))
                        .flex_none()
                        .w_full()
                        .h(px(25.))
                        .px(px(6.))
                        .gap(px(6.))
                        .rounded(px(5.))
                        .items_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.spawn_open_commit_diff(
                                    commit_row.clone(),
                                    f_idx,
                                    files_snapshot.clone(),
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(12.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(status_col)
                                .child(status_ch.to_string()),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(5.))
                                .items_center()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(fg)
                                        .child(fname),
                                )
                                .when(!dir_part.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(muted)
                                            .child(dir_part),
                                    )
                                })
                                .when_some(rename_note, |d, orig| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .text_color(muted)
                                            .child(format!("← {orig}")),
                                    )
                                }),
                        )
                        .when(is_bin, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.5))
                                    .text_color(muted)
                                    .child("BIN"),
                            )
                        })
                        .when_some(added.filter(|&a| a > 0), |d, a| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.success)
                                    .child(format!("+{a}")),
                            )
                        })
                        .when_some(removed.filter(|&r| r > 0), |d, r| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.danger)
                                    .child(format!("−{r}")),
                            )
                        }),
                );
            }
        }

        v_flex()
            .id("scm-commit-detail-drawer")
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(30.))
                    .px(px(10.))
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.5))
                    .child(
                        Button::new("scm-commit-detail-back")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ChevronLeft).xsmall())
                            .label(t(L10nKey::ScmBackToChanges))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected_commit = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    fn render_commit_graph_section(&self, full_height: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = sidebar_hover_bg(cx);
        let lanes = cx
            .try_global::<ActiveLanes>()
            .map(|l| l.0)
            .unwrap_or_else(|| default_lanes(theme.mode.is_dark()));

        let scope_is_all = matches!(self.graph_scope, GraphScope::All);
        let scope_label = if scope_is_all {
            if is_zh() { "全部分支" } else { "All" }
        } else if is_zh() {
            "当前分支"
        } else {
            "Current"
        };
        let commit_count = self
            .commit_page
            .as_ref()
            .map_or(self.commits.len(), |p| p.commits.len());

        let header = h_flex()
            .id("scm-graph-header")
            .flex_none()
            .w_full()
            .h(px(28.))
            .px(px(10.))
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(theme.border.opacity(0.55))
            .child(
                h_flex()
                    .id("scm-graph-fold-toggle")
                    .gap(px(5.))
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if !this.show_history {
                                this.graph_open = !this.graph_open;
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        Icon::new(if self.graph_open || full_height {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(11.))
                        .text_color(muted),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(muted)
                            .child(t(L10nKey::ScmGraphTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(muted)
                            .child(commit_count.to_string()),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        Button::new("scm-graph-filter-btn")
                            .ghost()
                            .xsmall()
                            .icon(Icon::empty().path("icons/search.svg").size(px(11.)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.graph_filter_visible = !this.graph_filter_visible;
                                if this.graph_filter_visible {
                                    this.graph_filter_input.update(cx, |inp, cx| {
                                        inp.focus(window, cx);
                                    });
                                } else {
                                    this.graph_filter_input.update(cx, |inp, cx| {
                                        inp.set_value(String::new(), window, cx);
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("scm-graph-scope-btn")
                            .ghost()
                            .xsmall()
                            .label(scope_label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.graph_scope = if matches!(this.graph_scope, GraphScope::All) {
                                    GraphScope::HeadAndUpstream
                                } else {
                                    GraphScope::All
                                };
                                this.refresh(cx);
                            })),
                    ),
            );

        if !self.graph_open && !full_height {
            return header.into_any_element();
        }

        let filter_q = self
            .graph_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let mut scroll = v_flex()
            .id("scm-graph-scroll")
            .w_full()
            .when(full_height, |s| s.flex_1().min_h_0())
            .when(!full_height, |s| s.h(px(230.)))
            .overflow_y_scroll()
            .px(px(6.))
            .py(px(4.));

        let Some(page) = self.commit_page.clone() else {
            return v_flex()
                .flex_none()
                .w_full()
                .child(header)
                .child(
                    div()
                        .px(px(12.))
                        .py(px(10.))
                        .text_size(px(11.5))
                        .text_color(muted)
                        .child(t(L10nKey::ScmGraphEmpty)),
                )
                .into_any_element();
        };

        if page.commits.is_empty() {
            return v_flex()
                .w_full()
                .when(full_height, |d| d.flex_1().min_h_0())
                .when(!full_height, |d| d.flex_none())
                .child(header)
                .child(
                    div()
                        .px(px(12.))
                        .py(px(10.))
                        .text_size(px(11.5))
                        .text_color(muted)
                        .child(t(L10nKey::ScmGraphEmpty)),
                )
                .into_any_element();
        }

        let visible_lanes = (page.max_lanes as usize).clamp(1, GRAPH_MAX_VISIBLE_LANES);
        let gutter_w = GRAPH_PAD_L + visible_lanes as f32 * GRAPH_LANE_W + GRAPH_PAD_R;
        let overflowing = page.max_lanes as usize > visible_lanes || page.truncated_lanes;
        let is_filtering = !filter_q.is_empty();

        let mut rows_stack = v_flex().w_full();
        let mut rendered_count = 0usize;

        for (idx, commit) in page.commits.iter().enumerate() {
            if is_filtering {
                let hay_subj = commit.summary.to_ascii_lowercase();
                let hay_auth = commit.author.name.to_ascii_lowercase();
                let hay_sha = commit.oid.to_ascii_lowercase();
                let hay_ref = commit
                    .refs
                    .iter()
                    .any(|r| r.short.to_ascii_lowercase().contains(&filter_q));
                if !hay_subj.contains(&filter_q)
                    && !hay_auth.contains(&filter_q)
                    && !hay_sha.contains(&filter_q)
                    && !hay_ref
                {
                    continue;
                }
            }
            rendered_count += 1;
            let commit_owned = commit.clone();
            let sha_for_copy = commit.oid.clone();
            let age_text = format_relative_age(commit.author.at.unix);
            let top_ref = commit.refs.first().cloned();
            let extra_refs = commit.refs.len().saturating_sub(1);
            let node_lane = page
                .rows
                .get(idx)
                .map_or(0, |r| r.node.min(visible_lanes.saturating_sub(1) as Lane));
            let dot_color: Hsla =
                gpui_kit::rgb(lanes.ink[(node_lane as usize).min(LANE_SLOTS - 1)]).into();

            let weak_copy = cx.entity().downgrade();
            let weak_open = cx.entity().downgrade();
            let commit_menu = commit.clone();

            rows_stack = rows_stack.child(
                h_flex()
                    .id(("scm-graph-row", idx))
                    .flex_none()
                    .w_full()
                    .h(px(GRAPH_ROW_H))
                    .pr(px(6.))
                    .gap(px(6.))
                    .rounded(px(4.))
                    .items_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.open_commit_detail(commit_owned.clone(), cx);
                        }),
                    )
                    .context_menu(move |menu, _window, _cx| {
                        let sha = sha_for_copy.clone();
                        let w1 = weak_copy.clone();
                        let w2 = weak_open.clone();
                        let c2 = commit_menu.clone();
                        menu.item(PopupMenuItem::new(t(L10nKey::ScmCopyCommitSha)).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()));
                                let _ = w1.update(cx, |this, cx| {
                                    this.status_message = Some(if is_zh() {
                                        "已复制提交 SHA".to_string()
                                    } else {
                                        "Copied commit SHA".to_string()
                                    });
                                    cx.notify();
                                });
                            },
                        ))
                        .item(
                            PopupMenuItem::new(if is_zh() {
                                "查看完整提交差异"
                            } else {
                                "View Commit Diff"
                            })
                            .on_click(move |_, window, cx| {
                                let _ = w2.update(cx, |this, cx| {
                                    this.spawn_open_commit_diff(
                                        c2.clone(),
                                        0,
                                        Vec::new(),
                                        window,
                                        cx,
                                    );
                                });
                            }),
                        )
                    })
                    // Reserve gutter width for multi-lane canvas overlay (or single dot while filtering)
                    .child(
                        h_flex()
                            .flex_none()
                            .w(px(if is_filtering { 16.0 } else { gutter_w }))
                            .h_full()
                            .items_center()
                            .justify_center()
                            .when(is_filtering, |g| {
                                g.child(div().size(px(6.)).rounded(px(3.)).bg(dot_color))
                            }),
                    )
                    .when_some(top_ref, |row_el, deco| {
                        let (pill_bg, pill_fg) = ref_pill_colors(&deco, &theme);
                        let label = if extra_refs > 0 {
                            format!("{} +{}", truncate_chars(&deco.short, 12), extra_refs)
                        } else {
                            truncate_chars(&deco.short, 14)
                        };
                        row_el.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(pill_bg)
                                .text_size(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pill_fg)
                                .child(label),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(fg)
                            .child(commit.summary.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(64.))
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(muted.opacity(0.85))
                            .child(commit.author.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(28.))
                            .text_right()
                            .text_size(px(10.5))
                            .text_color(muted)
                            .child(age_text),
                    ),
            );
        }

        if is_filtering && rendered_count == 0 {
            rows_stack = rows_stack.child(
                div()
                    .flex_none()
                    .px(px(8.))
                    .py(px(10.))
                    .text_size(px(11.5))
                    .text_color(muted)
                    .child(if is_zh() {
                        "无匹配提交"
                    } else {
                        "No matching commits"
                    }),
            );
        }

        if is_filtering {
            scroll = scroll.child(rows_stack);
        } else {
            let paint_page = page.clone();
            let surface_hole = theme.sidebar;
            let total_h = page.rows.len() as f32 * GRAPH_ROW_H;
            let graph_overlay = canvas(
                |_, _, _| (),
                move |bounds, (), window, _cx| {
                    paint_commit_graph(
                        &paint_page,
                        visible_lanes,
                        overflowing,
                        &lanes,
                        surface_hole,
                        bounds,
                        window,
                    );
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .w(px(gutter_w))
            .h(px(total_h));

            scroll = scroll.child(
                div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .child(rows_stack)
                    .child(graph_overlay),
            );
        }

        if !page.complete && !is_filtering {
            scroll = scroll.child(
                div()
                    .flex_none()
                    .w_full()
                    .pt(px(4.))
                    .pb(px(6.))
                    .px(px(6.))
                    .child(
                        Button::new("scm-graph-load-more")
                            .ghost()
                            .xsmall()
                            .w_full()
                            .label(if self.graph_loading_more {
                                if is_zh() {
                                    "加载中…"
                                } else {
                                    "Loading…"
                                }
                            } else {
                                t(L10nKey::ScmGraphLoadMore)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_commits(cx);
                            })),
                    ),
            );
        }

        v_flex()
            .w_full()
            .when(full_height, |d| d.flex_1().min_h_0())
            .when(!full_height, |d| d.flex_none())
            .child(header)
            .when(self.graph_filter_visible, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .py(px(4.))
                        .child(Input::new(&self.graph_filter_input).xsmall()),
                )
            })
            .child(scroll)
            .into_any_element()
    }

    fn render_group_entries(
        &self,
        group: ChangeGroupKind,
        items: &[(usize, &ScmEntry)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.view_mode {
            ScmChangesViewMode::Flat => {
                let mut list = v_flex().flex_none().w_full().gap(px(1.));
                for &(idx, entry) in items {
                    list = list.child(self.render_single_file_row(idx, entry, group, 0, true, cx));
                }
                list.into_any_element()
            }
            ScmChangesViewMode::Tree => {
                let nodes = build_compacted_scm_tree(items);
                let list = v_flex().flex_none().w_full().gap(px(1.));
                self.append_tree_nodes(list, &nodes, group, 0, cx)
                    .into_any_element()
            }
        }
    }

    fn append_tree_nodes(
        &self,
        mut out: gpui_kit::Div,
        nodes: &[ScmTreeNode<'_>],
        group: ChangeGroupKind,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let theme = cx.theme().clone();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = sidebar_hover_bg(cx);
        let group_tag = match group {
            ChangeGroupKind::Merge => "m",
            ChangeGroupKind::Staged => "s",
            ChangeGroupKind::Changes => "c",
            ChangeGroupKind::Untracked => "u",
        };

        for node in nodes {
            match node {
                ScmTreeNode::Dir {
                    key,
                    display_name,
                    children,
                } => {
                    let dir_key = format!("{group_tag}:{key}");
                    let is_collapsed = self.collapsed_dirs.contains(&dir_key);
                    let toggle_key = dir_key.clone();
                    let indent = 6.0 + depth as f32 * 12.0;

                    out = out.child(
                        h_flex()
                            .id(ElementId::Name(SharedString::from(format!(
                                "scm-tree-dir-{dir_key}"
                            ))))
                            .flex_none()
                            .w_full()
                            .h(px(23.))
                            .pl(px(indent))
                            .pr(px(6.))
                            .gap(px(5.))
                            .rounded(px(4.))
                            .items_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if !this.collapsed_dirs.remove(&toggle_key) {
                                        this.collapsed_dirs.insert(toggle_key.clone());
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(
                                Icon::new(if is_collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(px(10.))
                                .text_color(muted),
                            )
                            .child(
                                Icon::empty()
                                    .path(if is_collapsed {
                                        "icons/folder-closed.svg"
                                    } else {
                                        "icons/folder-open.svg"
                                    })
                                    .size(px(12.))
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(fg.opacity(0.9))
                                    .child(display_name.clone()),
                            ),
                    );
                    if !is_collapsed {
                        out = self.append_tree_nodes(out, children, group, depth + 1, cx);
                    }
                }
                ScmTreeNode::File { idx, entry } => {
                    out = out
                        .child(self.render_single_file_row(*idx, entry, group, depth, false, cx));
                }
            }
        }
        out
    }

    fn render_single_file_row(
        &self,
        idx: usize,
        entry: &ScmEntry,
        group: ChangeGroupKind,
        depth: usize,
        show_parent_dir: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = sidebar_hover_bg(cx);
        let selected_bg = cx
            .try_global::<lyrel_ui_base::presets::Surfaces>()
            .map(|s| Hsla::from(gpui_kit::rgb(s.sidebar.selected)))
            .unwrap_or(theme.list_active);

        let staged_section = matches!(group, ChangeGroupKind::Staged);
        let status_ch = match group {
            ChangeGroupKind::Merge => 'U',
            ChangeGroupKind::Staged => entry.index_status,
            ChangeGroupKind::Untracked => 'U',
            ChangeGroupKind::Changes => entry.worktree_status,
        };
        let status_color = match group {
            ChangeGroupKind::Merge => theme.danger,
            ChangeGroupKind::Untracked => theme.success,
            _ => status_letter_color(status_ch, &theme),
        };

        let (fname, dir_part) = split_filename_and_dir(&entry.path);
        let is_selected = self.selected_path.as_deref() == Some(entry.path.as_str());
        let p_open = entry.path.clone();
        let p_stage = entry.path.clone();
        let p_discard = entry.path.clone();
        let is_untracked = entry.is_untracked();
        let indent = 6.0 + depth as f32 * 12.0;
        let g_prefix = match group {
            ChangeGroupKind::Merge => "m",
            ChangeGroupKind::Staged => "s",
            ChangeGroupKind::Changes => "c",
            ChangeGroupKind::Untracked => "u",
        };

        h_flex()
            .id(ElementId::Name(SharedString::from(format!(
                "scm-row-{g_prefix}-{idx}"
            ))))
            .group("scm-row")
            .flex_none()
            .w_full()
            .h(px(25.))
            .pl(px(indent))
            .pr(px(6.))
            .gap(px(5.))
            .rounded(px(5.))
            .items_center()
            .cursor_pointer()
            .bg(if is_selected {
                selected_bg
            } else {
                theme.transparent
            })
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.selected_path = Some(p_open.clone());
                    this.spawn_open_working_file_diff(
                        p_open.clone(),
                        staged_section,
                        status_ch,
                        window,
                        cx,
                    );
                    cx.notify();
                }),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .items_center()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.2))
                            .text_color(if matches!(group, ChangeGroupKind::Merge) {
                                theme.danger
                            } else {
                                fg
                            })
                            .child(fname),
                    )
                    .when(show_parent_dir && !dir_part.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(muted)
                                .child(dir_part),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(2.))
                    .items_center()
                    .opacity(0.)
                    .group_hover("scm-row", |s| s.opacity(1.))
                    .when(!staged_section, |actions| {
                        actions.child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "scm-discard-{g_prefix}-{idx}"
                                ))))
                                .px(px(4.))
                                .rounded(px(3.))
                                .text_size(px(11.5))
                                .text_color(muted)
                                .hover(move |s| s.bg(hover_bg).text_color(theme.danger))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.spawn_discard_single(
                                            p_discard.clone(),
                                            is_untracked,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child("↺"),
                        )
                    })
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "scm-stage-act-{g_prefix}-{idx}"
                            ))))
                            .px(px(4.))
                            .rounded(px(3.))
                            .text_size(px(12.))
                            .text_color(muted)
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let rp = RepoPath::from_bytes(p_stage.as_bytes());
                                    let op = if staged_section {
                                        GitOp::Unstage { paths: vec![rp] }
                                    } else {
                                        GitOp::Stage { paths: vec![rp] }
                                    };
                                    this.spawn_git_op(op, None, cx);
                                }),
                            )
                            .child(if staged_section { "−" } else { "+" }),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(13.))
                    .text_right()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(status_color)
                    .child(status_ch.to_string()),
            )
            .into_any_element()
    }
}

impl Render for ScmPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = sidebar_hover_bg(cx);

        // Restore per-repo draft into `commit_input` if repository switched and input is out of sync.
        let repo_key = self.repo_root.clone().unwrap_or_else(|| self.cwd.clone());
        if let Some(saved_draft) = self.drafts_by_repo.get(&repo_key).cloned()
            && self.commit_input.read(cx).value().as_str() != saved_draft
        {
            self.commit_input.update(cx, |inp, cx| {
                inp.set_value(saved_draft, window, cx);
            });
        }

        if self.repo_root.is_none() {
            return v_flex()
                .id("scm-panel")
                .size_full()
                .px(px(14.))
                .py(px(16.))
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(fg)
                        .child(t(L10nKey::PanelNotAGitRepo)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(muted)
                        .child(t(L10nKey::PanelNotAGitRepoHint)),
                )
                .into_any_element();
        }

        // Top toolbar: Branch switcher + ahead/behind pill + Sync/Fetch/Pull/Push + Tree/Flat + Graph + Refresh
        let short_branch = truncate_chars(&self.branch, 13);
        let ab_badge = self.ahead_behind.and_then(|(ahead, behind)| {
            if ahead == 0 && behind == 0 {
                None
            } else {
                let mut parts = Vec::new();
                if ahead > 0 {
                    parts.push(format!("↑{ahead}"));
                }
                if behind > 0 {
                    parts.push(format!("↓{behind}"));
                }
                Some(parts.join(" "))
            }
        });

        let is_tree = self.view_mode == ScmChangesViewMode::Tree;
        let show_history = self.show_history;

        let header = h_flex()
            .id("scm-header-bar")
            .flex_none()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .items_center()
            .justify_between()
            .gap(px(4.))
            .child(
                h_flex()
                    .min_w_0()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        Button::new("scm-branch-dropdown")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.branch_picker_open {
                                    this.branch_picker_open = false;
                                    cx.notify();
                                } else {
                                    this.focus_branch_picker(window, cx);
                                }
                            }))
                            .child(
                                h_flex()
                                    .gap(px(4.))
                                    .items_center()
                                    .child(
                                        Icon::empty()
                                            .path("icons/git-branch.svg")
                                            .size(px(12.5))
                                            .text_color(muted),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(fg)
                                            .child(short_branch),
                                    )
                                    .child(
                                        Icon::new(IconName::ChevronDown)
                                            .size(px(10.))
                                            .text_color(muted),
                                    ),
                            ),
                    )
                    .when_some(ab_badge, |row, badge| {
                        row.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.primary.opacity(0.14))
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(10.5))
                                .text_color(theme.primary)
                                .child(badge),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(2.))
                    .items_center()
                    // Tree / Flat toggle
                    .child(
                        Button::new("scm-toggle-tree-flat")
                            .ghost()
                            .xsmall()
                            .icon(
                                Icon::empty()
                                    .path(if is_tree {
                                        "icons/list-tree.svg"
                                    } else {
                                        "icons/list-flat.svg"
                                    })
                                    .size(px(12.)),
                            )
                            .tooltip(if is_tree {
                                t(L10nKey::ScmViewAsList)
                            } else {
                                t(L10nKey::ScmViewAsTree)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.view_mode = match this.view_mode {
                                    ScmChangesViewMode::Flat => ScmChangesViewMode::Tree,
                                    ScmChangesViewMode::Tree => ScmChangesViewMode::Flat,
                                };
                                cx.notify();
                            })),
                    )
                    // Full History / Changes toggle
                    .child(
                        Button::new("scm-toggle-history")
                            .ghost()
                            .xsmall()
                            .icon(Icon::empty().path("icons/git-commit.svg").size(px(12.)))
                            .tooltip(t(L10nKey::ScmGraphTitle))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_history = !this.show_history;
                                if this.show_history {
                                    this.graph_open = true;
                                }
                                cx.notify();
                            })),
                    )
                    // Fetch
                    .child(
                        Button::new("scm-fetch-btn")
                            .ghost()
                            .xsmall()
                            .label("⟳")
                            .tooltip(t(L10nKey::ScmFetch))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.spawn_git_op(
                                    GitOp::Fetch {
                                        remote: None,
                                        prune: true,
                                    },
                                    Some(t(L10nKey::ScmFetch).to_string()),
                                    cx,
                                );
                            })),
                    )
                    // Pull
                    .child(
                        Button::new("scm-pull-btn")
                            .ghost()
                            .xsmall()
                            .label("↓")
                            .tooltip(t(L10nKey::ScmPull))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.spawn_git_op(
                                    GitOp::Pull {
                                        mode: PullMode::FfOnly,
                                    },
                                    Some(t(L10nKey::ScmPull).to_string()),
                                    cx,
                                );
                            })),
                    )
                    // Push
                    .child(
                        Button::new("scm-push-btn")
                            .ghost()
                            .xsmall()
                            .label("↑")
                            .tooltip(t(L10nKey::ScmPush))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let (remote, rbranch) = this
                                    .upstream
                                    .as_deref()
                                    .and_then(|u| u.split_once('/'))
                                    .map(|(r, b)| (r.to_string(), b.to_string()))
                                    .unwrap_or_else(|| ("origin".to_string(), this.branch.clone()));
                                let set_up = this.upstream.is_none();
                                this.spawn_git_op(
                                    GitOp::Push {
                                        remote,
                                        branch: rbranch,
                                        set_upstream: set_up,
                                        force_with_lease: false,
                                    },
                                    Some(t(L10nKey::ScmPush).to_string()),
                                    cx,
                                );
                            })),
                    )
                    // Sync
                    .child(
                        Button::new("scm-sync-btn")
                            .ghost()
                            .xsmall()
                            .icon(Icon::empty().path("icons/git-sync.svg").size(px(12.)))
                            .tooltip(t(L10nKey::ScmSync))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sync_remote(cx);
                            })),
                    )
                    // Refresh
                    .child(
                        Button::new("scm-refresh")
                            .ghost()
                            .xsmall()
                            .icon(Icon::empty().path("icons/refresh.svg").size(px(12.)))
                            .tooltip(t(L10nKey::ScmRefresh))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            );

        // If a Commit Detail drawer is open, render it below the header.
        if let Some(detail) = self.selected_commit.clone() {
            let detail_view = self.render_commit_detail(&detail, cx);
            return v_flex()
                .id("scm-panel")
                .size_full()
                .text_color(fg)
                .child(header)
                .when(self.branch_picker_open, |p| {
                    p.child(self.render_branch_picker_card(cx))
                })
                .child(detail_view)
                .children(self.render_status_banner(cx))
                .into_any_element();
        }

        // If dedicated History view is toggled, fill the body with the Commit Graph.
        if show_history {
            return v_flex()
                .id("scm-panel")
                .size_full()
                .text_color(fg)
                .child(header)
                .when(self.branch_picker_open, |p| {
                    p.child(self.render_branch_picker_card(cx))
                })
                .child(self.render_commit_graph_section(true, cx))
                .children(self.render_status_banner(cx))
                .into_any_element();
        }

        // Changes body + Commit box + collapsible multi-lane Commit Graph below
        let mut body = v_flex()
            .id("scm-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(10.))
            .py(px(4.))
            .gap(px(6.));

        let staged_count = self.entries.iter().filter(|e| e.is_staged()).count();
        let msg_nonempty = !self.commit_input.read(cx).value().trim().is_empty();
        let can_commit =
            !self.busy_commit && ((msg_nonempty && !self.entries.is_empty()) || self.amend_mode);

        // Commit box card (always visible so Amend works even when working tree is clean!)
        let commit_word = if is_zh() { "提交" } else { "Commit" };
        let commit_label = if self.amend_mode {
            format!("{commit_word} ({})", t(L10nKey::ScmAmendBadge))
        } else if staged_count > 0 {
            format!("{commit_word} ({staged_count})")
        } else if is_zh() {
            "全部暂存并提交".to_string()
        } else {
            "Commit All".to_string()
        };

        let commit_card = v_flex()
            .id("scm-commit-card")
            .flex_none()
            .w_full()
            .p(px(6.))
            .gap(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border.opacity(0.65))
            .bg(theme.secondary.opacity(0.28))
            .child(Input::new(&self.commit_input).small())
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("scm-toggle-amend")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .bg(if self.amend_mode {
                                theme.primary.opacity(0.18)
                            } else {
                                theme.transparent
                            })
                            .text_color(if self.amend_mode {
                                theme.primary
                            } else {
                                muted
                            })
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_amend(window, cx);
                                }),
                            )
                            .child(t(L10nKey::ScmAmendBadge)),
                    )
                    .child(
                        Button::new("scm-commit-submit")
                            .primary()
                            .xsmall()
                            .label(commit_label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if can_commit {
                                    this.commit_now(window, cx);
                                }
                            })),
                    ),
            );
        body = body.child(commit_card);

        if self.entries.is_empty() {
            body = body.child(
                v_flex()
                    .flex_none()
                    .px(px(4.))
                    .py(px(8.))
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(fg)
                            .child(t(L10nKey::PanelNoChanges)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(muted)
                            .child(t(L10nKey::PanelNoChangesHint)),
                    ),
            );
        } else {
            // Changes filter + Stage All / Discard All toolbar
            body = body.child(
                h_flex()
                    .flex_none()
                    .w_full()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.filter_input).xsmall()),
                    )
                    .child(
                        Button::new("scm-toolbar-stage-all")
                            .ghost()
                            .xsmall()
                            .label("+")
                            .tooltip(t(L10nKey::ScmStageAll))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.spawn_git_op(GitOp::StageAll, None, cx);
                            })),
                    )
                    .child(
                        Button::new("scm-toolbar-discard-all")
                            .ghost()
                            .xsmall()
                            .label("↺")
                            .tooltip(t(L10nKey::ScmDiscardAll))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.discard_all_confirmed(window, cx);
                            })),
                    ),
            );

            let filter_q = self
                .filter_input
                .read(cx)
                .value()
                .trim()
                .to_ascii_lowercase();
            let matches_filter = |e: &ScmEntry| {
                filter_q.is_empty() || e.path.to_ascii_lowercase().contains(&filter_q)
            };

            let merge_entries: Vec<(usize, &ScmEntry)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.is_conflicted() && matches_filter(e))
                .collect();
            let staged_entries: Vec<(usize, &ScmEntry)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.is_staged() && matches_filter(e))
                .collect();
            let tracked_changes: Vec<(usize, &ScmEntry)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    !e.is_conflicted()
                        && !e.is_untracked()
                        && e.worktree_status != ' '
                        && matches_filter(e)
                })
                .collect();
            let untracked_entries: Vec<(usize, &ScmEntry)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.is_untracked() && matches_filter(e))
                .collect();

            // 1. Merge Conflicts group (above Staged)
            if !merge_entries.is_empty() {
                let collapsed = self.merge_collapsed;
                let count = merge_entries.len();
                let merge_paths: Vec<RepoPath> = merge_entries
                    .iter()
                    .map(|(_, e)| RepoPath::from_bytes(e.path.as_bytes()))
                    .collect();
                body = body.child(
                    h_flex()
                        .id("scm-sec-merge")
                        .flex_none()
                        .w_full()
                        .h(px(24.))
                        .px(px(4.))
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(theme.danger)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.merge_collapsed = !this.merge_collapsed;
                                cx.notify();
                            }),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(10.))
                                    .text_color(theme.danger),
                                )
                                .child(t(L10nKey::ScmGroupMerge)),
                        )
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .child(
                                    div()
                                        .id("scm-stage-all-merge")
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.spawn_git_op(
                                                    GitOp::Stage {
                                                        paths: merge_paths.clone(),
                                                    },
                                                    None,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("+"),
                                )
                                .child(div().child(count.to_string())),
                        ),
                );
                if !collapsed {
                    body = body.child(self.render_group_entries(
                        ChangeGroupKind::Merge,
                        &merge_entries,
                        cx,
                    ));
                }
            }

            // 2. Staged group
            if !staged_entries.is_empty() {
                let collapsed = self.staged_collapsed;
                let count = staged_entries.len();
                body = body.child(
                    h_flex()
                        .id("scm-sec-staged")
                        .flex_none()
                        .w_full()
                        .h(px(24.))
                        .px(px(4.))
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(muted)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.staged_collapsed = !this.staged_collapsed;
                                cx.notify();
                            }),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(10.))
                                    .text_color(muted),
                                )
                                .child(t(L10nKey::ScmGroupStaged)),
                        )
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .child(
                                    div()
                                        .id("scm-unstage-all")
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.spawn_git_op(GitOp::UnstageAll, None, cx);
                                            }),
                                        )
                                        .child("−"),
                                )
                                .child(div().child(count.to_string())),
                        ),
                );
                if !collapsed {
                    body = body.child(self.render_group_entries(
                        ChangeGroupKind::Staged,
                        &staged_entries,
                        cx,
                    ));
                }
            }

            // 3. Tracked Changes group
            if !tracked_changes.is_empty() {
                let collapsed = self.changes_collapsed;
                let count = tracked_changes.len();
                let tracked_paths: Vec<RepoPath> = tracked_changes
                    .iter()
                    .map(|(_, e)| RepoPath::from_bytes(e.path.as_bytes()))
                    .collect();
                let tracked_discard_paths = tracked_paths.clone();
                body = body.child(
                    h_flex()
                        .id("scm-sec-changes")
                        .flex_none()
                        .w_full()
                        .h(px(24.))
                        .px(px(4.))
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(muted)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.changes_collapsed = !this.changes_collapsed;
                                cx.notify();
                            }),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(10.))
                                    .text_color(muted),
                                )
                                .child(t(L10nKey::ScmGroupChanges)),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child({
                                    let danger = theme.danger;
                                    div()
                                        .id("scm-discard-tracked-group")
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .hover(move |s| s.bg(hover_bg).text_color(danger))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.confirm_and_discard_subset(
                                                    tracked_discard_paths.clone(),
                                                    Vec::new(),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("↺")
                                })
                                .child(
                                    div()
                                        .id("scm-stage-all-changes")
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.spawn_git_op(
                                                    GitOp::Stage {
                                                        paths: tracked_paths.clone(),
                                                    },
                                                    None,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("+"),
                                )
                                .child(div().child(count.to_string())),
                        ),
                );
                if !collapsed {
                    body = body.child(self.render_group_entries(
                        ChangeGroupKind::Changes,
                        &tracked_changes,
                        cx,
                    ));
                }
            }

            // 4. Untracked group
            if !untracked_entries.is_empty() {
                let collapsed = self.untracked_collapsed;
                let count = untracked_entries.len();
                let untracked_paths: Vec<RepoPath> = untracked_entries
                    .iter()
                    .map(|(_, e)| RepoPath::from_bytes(e.path.as_bytes()))
                    .collect();
                let untracked_discard_paths = untracked_paths.clone();
                body = body.child(
                    h_flex()
                        .id("scm-sec-untracked")
                        .flex_none()
                        .w_full()
                        .h(px(24.))
                        .px(px(4.))
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(muted)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.untracked_collapsed = !this.untracked_collapsed;
                                cx.notify();
                            }),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(10.))
                                    .text_color(muted),
                                )
                                .child(t(L10nKey::ScmGroupUntracked)),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child({
                                    let danger = theme.danger;
                                    div()
                                        .id("scm-discard-untracked-group")
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .hover(move |s| s.bg(hover_bg).text_color(danger))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.confirm_and_discard_subset(
                                                    Vec::new(),
                                                    untracked_discard_paths.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("↺")
                                })
                                .child(
                                    div()
                                        .id("scm-stage-all-untracked")
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.spawn_git_op(
                                                    GitOp::Stage {
                                                        paths: untracked_paths.clone(),
                                                    },
                                                    None,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("+"),
                                )
                                .child(div().child(count.to_string())),
                        ),
                );
                if !collapsed {
                    body = body.child(self.render_group_entries(
                        ChangeGroupKind::Untracked,
                        &untracked_entries,
                        cx,
                    ));
                }
            }
        }

        let graph_section = self.render_commit_graph_section(false, cx);
        let status_banner = self.render_status_banner(cx);

        v_flex()
            .id("scm-panel")
            .size_full()
            .text_color(fg)
            .child(header)
            .when(self.branch_picker_open, |p| {
                p.child(self.render_branch_picker_card(cx))
            })
            .child(body)
            .child(graph_section)
            .children(status_banner)
            .into_any_element()
    }
}

#[allow(dead_code)]
impl ScmPanel {
    fn confirm_and_discard_subset(
        &mut self,
        tracked: Vec<RepoPath>,
        untracked: Vec<RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let total = tracked.len() + untracked.len();
        if total == 0 {
            return;
        }
        let msg = if tracked.is_empty() {
            if is_zh() {
                format!("确认删除 {total} 个未跟踪文件？")
            } else {
                format!("Delete {total} untracked files?")
            }
        } else if is_zh() {
            format!("确认放弃 {total} 个文件的更改？")
        } else {
            format!("Discard changes in {total} files?")
        };
        let buttons = confirm_answers(t(L10nKey::ScmDiscard), t(L10nKey::Cancel));
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            &msg,
            Some(if is_zh() {
                "此操作不可撤销。"
            } else {
                "This action cannot be undone."
            }),
            &buttons,
            cx,
        );
        let host = self.host.clone();
        let head = self.head.clone();
        cx.spawn(async move |weak, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let res = cx
                .background_executor()
                .spawn(
                    async move { discard_paths_on_host(&host, &root, &head, &tracked, &untracked) },
                )
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Err(err) = res {
                    this.status_message = Some(format!("{err}"));
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn render_status_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let msg = self.status_message.clone()?;
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let lower = msg.to_ascii_lowercase();
        let is_err = lower.contains("failed")
            || lower.contains("error")
            || lower.contains("fatal")
            || lower.contains("rejected")
            || msg.contains("失败")
            || msg.contains("错误");
        Some(
            h_flex()
                .flex_none()
                .px(px(10.))
                .py(px(4.))
                .border_t_1()
                .border_color(theme.border.opacity(0.5))
                .bg(if is_err {
                    theme.danger.opacity(0.12)
                } else {
                    theme.secondary.opacity(0.5)
                })
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(if is_err { theme.danger } else { muted })
                        .child(msg),
                )
                .child(
                    div()
                        .id("scm-dismiss-status")
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(muted)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.status_message = None;
                                cx.notify();
                            }),
                        )
                        .child("×"),
                )
                .into_any_element(),
        )
    }
}

/// Returns the current git branch for `cwd` through `Host::git`, if `cwd` lies
/// inside a repository.
#[allow(dead_code)]
pub(crate) fn probe_branch(host: &SharedHost, cwd: &Path) -> Option<String> {
    let host = host.clone();
    let cwd = cwd.to_path_buf();
    crate::ui::off_ui_thread(move || {
        let root = host.repo_root(&cwd).ok().flatten()?;
        host.git(&root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .filter(|o| o.success())
            .map(|o| o.stdout_trimmed())
            .filter(|b| !b.is_empty())
    })
}

// ── Background Host Snapshot & Diff Helpers ─────────────────────────────────

fn collect_scm_snapshot(
    host: &SharedHost,
    cwd: &Path,
    scope: &GraphScope,
    requested_commits: usize,
) -> ScmSnapshotPayload {
    let StatusProbe::Status(wt) = probe_status(&**host, cwd) else {
        return ScmSnapshotPayload::default();
    };
    let status_index = StatusIndex::build(&wt);
    let WorkingTreeStatus {
        root,
        head,
        upstream,
        ahead_behind,
        entries: raw_entries,
        prefilled_message,
        ..
    } = *wt;

    let branch = {
        let lbl = head.label();
        if lbl.is_empty() {
            "(unborn)".to_string()
        } else {
            lbl
        }
    };

    let mut status_by_path = BTreeMap::new();
    let mut entries = Vec::with_capacity(raw_entries.len());

    for se in &raw_entries {
        let deco = se.deco();
        let badge = deco_to_badge(deco);
        status_by_path.insert(se.path.text.clone(), badge);

        let (idx_ch, wt_ch) = if se.is_conflicted() {
            let ic = se.index.letter();
            let wc = se.worktree.letter();
            (
                if ic == ' ' { 'U' } else { ic },
                if wc == ' ' { 'U' } else { wc },
            )
        } else if se.is_untracked() {
            ('?', '?')
        } else {
            (se.index.letter(), se.worktree.letter())
        };

        entries.push(ScmEntry {
            path: se.path.text.clone(),
            index_status: idx_ch,
            worktree_status: wt_ch,
        });
    }

    let branches = local_branches(&**host, &root);

    let numstat_args: &[&str] = if head.has_commits() {
        &["diff", "--numstat", "HEAD"]
    } else {
        &["diff", "--numstat", "--cached"]
    };
    let (added_lines, removed_lines) = host
        .git(&root, numstat_args)
        .ok()
        .filter(|o| o.success())
        .map(|o| parse_numstat(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or((0, 0));

    let page = load_page(&**host, &root, scope, requested_commits).map(Arc::new);
    let commits: Vec<CommitSummary> = page
        .as_ref()
        .map(|p| {
            p.commits
                .iter()
                .map(|c| CommitSummary {
                    short_hash: c.short().to_string(),
                    subject: c.summary.clone(),
                    author: c.author.name.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let worktrees = host
        .git(&root, &["worktree", "list", "--porcelain"])
        .ok()
        .filter(|o| o.success())
        .map(|o| parse_worktrees(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();

    ScmSnapshotPayload {
        repo_root: Some(root),
        head,
        branch,
        upstream,
        ahead_behind,
        prefilled_message,
        branches,
        entries,
        raw_entries,
        status_index: Some(Arc::new(status_index)),
        status_by_path,
        added_lines,
        removed_lines,
        commits,
        commit_page: page,
        worktrees,
    }
}

fn discard_paths_on_host(
    host: &SharedHost,
    root: &Path,
    head: &HeadState,
    tracked: &[RepoPath],
    untracked: &[RepoPath],
) -> anyhow::Result<()> {
    if !tracked.is_empty() {
        run_op(
            &**host,
            root,
            &GitOp::DiscardWorktree {
                paths: tracked.to_vec(),
            },
            head,
        )
        .map_err(|e| anyhow::anyhow!("{}", e.detail))?;
    }
    if !untracked.is_empty() {
        // Attempt `git clean -fd` first; fall back to `SharedHost::remove` for any remaining path.
        let clean_res = run_op(
            &**host,
            root,
            &GitOp::DiscardUntracked {
                paths: untracked.to_vec(),
                directories: true,
            },
            head,
        );
        if clean_res.is_err() {
            for rp in untracked {
                let abs = host.join(root, rp.as_str());
                let _ = host.remove(&abs, true);
            }
        }
    }
    Ok(())
}

fn load_working_diff_bytes(
    host: &SharedHost,
    root: &Path,
    rel_path: &str,
    orig_path: Option<&str>,
    staged: bool,
) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let old_rel = orig_path.unwrap_or(rel_path);
    let head_spec = format!("HEAD:{old_rel}");
    let index_old_spec = format!(":{rel_path}");
    let old_bytes = host
        .git(
            root,
            &["show", if staged { &head_spec } else { &index_old_spec }],
        )
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout);

    let new_bytes = if staged {
        let index_new_spec = format!(":{rel_path}");
        host.git(root, &["show", &index_new_spec])
            .ok()
            .filter(|o| o.success())
            .map(|o| o.stdout)
    } else {
        let full = host.join(root, rel_path);
        host.read_file(&full, MAX_DIFF_BLOB_BYTES).ok()
    };
    (old_bytes, new_bytes)
}

#[allow(dead_code)]
fn load_all_commit_diff_entries(
    host: &SharedHost,
    root: &Path,
    rev: &str,
    files_hint: Option<Vec<CommitFile>>,
) -> Vec<DiffFileEntry> {
    let parent = load_commit(&**host, root, rev).and_then(|c| c.parents.first().cloned());
    load_all_commit_diff_entries_with_parent(host, root, rev, parent.as_deref(), files_hint)
}

fn load_all_commit_diff_entries_with_parent(
    host: &SharedHost,
    root: &Path,
    rev: &str,
    parent_rev: Option<&str>,
    files_hint: Option<Vec<CommitFile>>,
) -> Vec<DiffFileEntry> {
    let files = files_hint
        .or_else(|| commit_files(&**host, root, rev))
        .unwrap_or_default();
    let mut out = Vec::with_capacity(files.len());
    for cf in files {
        let badge = file_status_letter(cf.status);
        let old_rel = cf.orig_path.as_deref().unwrap_or(&cf.path);
        let old_bytes = if cf.status == FileStatus::Added {
            None
        } else if let Some(p_oid) = parent_rev {
            host.git(root, &["show", &format!("{p_oid}:{old_rel}")])
                .ok()
                .filter(|o| o.success())
                .map(|o| o.stdout)
        } else {
            None
        };
        let new_bytes = if cf.status == FileStatus::Deleted {
            None
        } else {
            host.git(root, &["show", &format!("{rev}:{}", cf.path)])
                .ok()
                .filter(|o| o.success())
                .map(|o| o.stdout)
        };
        out.push(DiffFileEntry::from_bytes(
            cf.path,
            cf.orig_path,
            true,
            badge,
            old_bytes.unwrap_or_default(),
            new_bytes.unwrap_or_default(),
        ));
    }
    out
}

// ── Tree Compaction for Changes ─────────────────────────────────────────────

enum ScmTreeNode<'a> {
    Dir {
        key: String,
        display_name: String,
        children: Vec<ScmTreeNode<'a>>,
    },
    File {
        idx: usize,
        entry: &'a ScmEntry,
    },
}

#[derive(Default)]
struct RawDirBuilder<'a> {
    subdirs: BTreeMap<String, RawDirBuilder<'a>>,
    files: Vec<(String, usize, &'a ScmEntry)>,
}

fn build_compacted_scm_tree<'a>(items: &[(usize, &'a ScmEntry)]) -> Vec<ScmTreeNode<'a>> {
    let mut root = RawDirBuilder::default();
    for &(idx, entry) in items {
        let parts: Vec<&str> = entry.path.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        let mut cur = &mut root;
        for &dir_seg in &parts[..parts.len() - 1] {
            cur = cur.subdirs.entry(dir_seg.to_string()).or_default();
        }
        cur.files
            .push((parts[parts.len() - 1].to_string(), idx, entry));
    }
    finalize_dir_builder(root, "")
}

fn finalize_dir_builder<'a>(builder: RawDirBuilder<'a>, prefix: &str) -> Vec<ScmTreeNode<'a>> {
    let mut out = Vec::new();
    for (name, mut sub) in builder.subdirs {
        let mut chain_name = name.clone();
        let mut chain_key = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        // Compact single-child directory chains (`a/b/c` when no files sit in `a` or `a/b`).
        while sub.files.is_empty() && sub.subdirs.len() == 1 {
            let (next_name, next_sub) = sub.subdirs.into_iter().next().unwrap();
            chain_name = format!("{chain_name}/{next_name}");
            chain_key = format!("{chain_key}/{next_name}");
            sub = next_sub;
        }
        let children = finalize_dir_builder(sub, &chain_key);
        out.push(ScmTreeNode::Dir {
            key: chain_key,
            display_name: chain_name,
            children,
        });
    }
    for (_fname, idx, entry) in builder.files {
        out.push(ScmTreeNode::File { idx, entry });
    }
    out
}

// ── Multi-Lane Commit Graph Canvas Painter ──────────────────────────────────

#[derive(Default)]
struct PaintBand {
    top: [Option<u32>; GRAPH_MAX_VISIBLE_LANES],
    bottom: [Option<u32>; GRAPH_MAX_VISIBLE_LANES],
    turns: Vec<(Lane, Lane, u32)>,
}

impl PaintBand {
    fn add_turn(&mut self, a: Lane, b: Lane, ink: u32) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if let Some(slot) = self.turns.iter_mut().find(|t| t.0 == lo && t.1 == hi) {
            slot.2 = ink;
        } else {
            self.turns.push((lo, hi, ink));
        }
    }
}

fn project_lane(lane: Lane, max_lanes: usize) -> Lane {
    lane.min(max_lanes.saturating_sub(1) as Lane)
}

fn lane_ink(column: Lane, color: u16, max_lanes: usize, overflowing: bool, lanes: &Lanes) -> u32 {
    if overflowing && column as usize + 1 == max_lanes {
        return lanes.overflow;
    }
    lanes.ink[(color as usize).min(LANE_SLOTS - 1)]
}

fn build_row_band(row: &GraphRow, max_lanes: usize, overflowing: bool, lanes: &Lanes) -> PaintBand {
    let mut band = PaintBand::default();
    let node = project_lane(row.node, max_lanes);
    for edge in &row.edges {
        let ink_for = |c: Lane| lane_ink(c, edge.color(), max_lanes, overflowing, lanes);
        match *edge {
            Edge::Pass { lane, .. } => {
                let c = project_lane(lane, max_lanes);
                band.top[c as usize] = Some(ink_for(c));
                band.bottom[c as usize] = Some(ink_for(c));
            }
            Edge::In { from, .. } => {
                let c = project_lane(from, max_lanes);
                band.top[c as usize] = Some(ink_for(c));
                if c != node {
                    band.add_turn(c, node, ink_for(c));
                }
            }
            Edge::Out { to, .. } => {
                let c = project_lane(to, max_lanes);
                band.bottom[c as usize] = Some(ink_for(c));
                if c != node {
                    band.add_turn(node, c, ink_for(c));
                }
            }
        }
    }
    band
}

fn snap_px(x: f32, scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0 {
        return x;
    }
    (x * scale).round() / scale
}

fn paint_commit_graph(
    page: &CommitPage,
    max_lanes: usize,
    overflowing: bool,
    lanes: &Lanes,
    surface_hole: Hsla,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let top = bounds.origin.y.as_f32();
    let left = bounds.origin.x.as_f32();
    let mask = window.content_mask().bounds;
    let first = (((mask.origin.y.as_f32() - top) / GRAPH_ROW_H).floor() as isize).max(0) as usize;
    let last = ((((mask.origin.y + mask.size.height).as_f32() - top) / GRAPH_ROW_H).ceil() as isize)
        .max(0) as usize;

    let cx_of = |col: Lane| -> f32 {
        left + snap_px(
            GRAPH_PAD_L + col as f32 * GRAPH_LANE_W + GRAPH_LANE_W * 0.5,
            scale,
        )
    };
    let vline = |x: f32, y0: f32, y1: f32| {
        Bounds::from_corners(
            point(px(x - GRAPH_LINE_W * 0.5), px(y0)),
            point(px(x + GRAPH_LINE_W * 0.5), px(y1)),
        )
    };

    for (i, row) in page
        .rows
        .iter()
        .enumerate()
        .take(last.min(page.rows.len()))
        .skip(first)
    {
        let y0 = top + i as f32 * GRAPH_ROW_H;
        let mid = y0 + GRAPH_ROW_H * 0.5;
        let band = build_row_band(row, max_lanes, overflowing, lanes);

        for (col, ink) in band.top.iter().enumerate() {
            if let Some(rgb) = ink {
                window.paint_quad(fill(
                    vline(cx_of(col as Lane), y0, mid),
                    Hsla::from(gpui_kit::rgb(*rgb)),
                ));
            }
        }
        for (col, ink) in band.bottom.iter().enumerate() {
            if let Some(rgb) = ink {
                window.paint_quad(fill(
                    vline(cx_of(col as Lane), mid, y0 + GRAPH_ROW_H),
                    Hsla::from(gpui_kit::rgb(*rgb)),
                ));
            }
        }
        for &(lo, hi, rgb) in &band.turns {
            window.paint_quad(fill(
                Bounds::from_corners(
                    point(
                        px(cx_of(lo) - GRAPH_LINE_W * 0.5),
                        px(mid - GRAPH_LINE_W * 0.5),
                    ),
                    point(
                        px(cx_of(hi) + GRAPH_LINE_W * 0.5),
                        px(mid + GRAPH_LINE_W * 0.5),
                    ),
                ),
                Hsla::from(gpui_kit::rgb(rgb)),
            ));
        }

        let node_col = project_lane(row.node, max_lanes);
        let node_ink: Hsla =
            gpui_kit::rgb(lane_ink(node_col, row.color, max_lanes, overflowing, lanes)).into();
        let is_head = page
            .commits
            .get(i)
            .is_some_and(|c| c.refs.iter().any(|r| r.is_head || r.kind == RefKind::Head));
        let cx = cx_of(node_col);
        let dot_bounds = |r: f32| {
            Bounds::from_corners(
                point(px(cx - r), px(mid - r)),
                point(px(cx + r), px(mid + r)),
            )
        };

        if row.parents > 1 {
            let r = GRAPH_DOT_R + 1.0;
            window.paint_quad(quad(
                dot_bounds(r),
                Corners::all(px(r)),
                surface_hole,
                Edges::all(px(GRAPH_RING_W)),
                node_ink,
                BorderStyle::Solid,
            ));
        } else if is_head {
            window.paint_quad(
                fill(dot_bounds(GRAPH_DOT_R + 0.5), node_ink)
                    .corner_radii(Corners::all(px(GRAPH_DOT_R + 0.5))),
            );
        } else {
            window.paint_quad(quad(
                dot_bounds(GRAPH_DOT_R),
                Corners::all(px(GRAPH_DOT_R)),
                surface_hole,
                Edges::all(px(GRAPH_RING_W)),
                node_ink,
                BorderStyle::Solid,
            ));
        }
    }
}

// ── Small Formatting & Theme Helpers ────────────────────────────────────────

fn is_zh() -> bool {
    current_language_code() == "zh-CN"
}

fn sidebar_hover_bg(cx: &App) -> Hsla {
    cx.try_global::<lyrel_ui_base::presets::Surfaces>()
        .map(|s| Hsla::from(gpui_kit::rgb(s.sidebar.hover)))
        .unwrap_or(cx.theme().list_hover)
}

fn default_lanes(dark: bool) -> Lanes {
    if dark {
        Lanes {
            ink: [0x58a6ff, 0x3fb950, 0xd29922, 0xf778ba, 0xbc8cff, 0x39c5cf],
            overflow: 0x8b949e,
        }
    } else {
        Lanes {
            ink: [0x0969da, 0x1a7f37, 0x9a6700, 0xbf3989, 0x8250df, 0x0598bc],
            overflow: 0x6e7781,
        }
    }
}

fn deco_to_badge(deco: DecoStatus) -> char {
    match deco {
        DecoStatus::Conflict => 'U',
        DecoStatus::Deleted => 'D',
        DecoStatus::Added | DecoStatus::Untracked => 'A',
        DecoStatus::Renamed => 'R',
        DecoStatus::Modified => 'M',
        DecoStatus::Ignored => '!',
    }
}

fn file_status_letter(status: FileStatus) -> char {
    match status {
        FileStatus::Added => 'A',
        FileStatus::Modified => 'M',
        FileStatus::Deleted => 'D',
        FileStatus::Renamed => 'R',
        FileStatus::Copied => 'C',
        FileStatus::TypeChanged => 'T',
        FileStatus::Unmerged => 'U',
    }
}

fn status_letter_color(ch: char, theme: &gpui_kit::component::Theme) -> Hsla {
    match ch {
        'A' => theme.success,
        'D' | 'U' => theme.danger,
        'R' | 'C' => theme.primary,
        _ => theme.warning,
    }
}

fn ref_pill_colors(deco: &RefDeco, theme: &gpui_kit::component::Theme) -> (Hsla, Hsla) {
    if deco.is_head || deco.kind == RefKind::Head {
        (theme.primary.opacity(0.20), theme.primary)
    } else {
        match deco.kind {
            RefKind::LocalBranch => (theme.success.opacity(0.16), theme.success),
            RefKind::Tag => (theme.warning.opacity(0.18), theme.warning),
            RefKind::RemoteBranch | RefKind::Head | RefKind::Other => {
                (theme.secondary.opacity(0.75), theme.muted_foreground)
            }
        }
    }
}

fn split_filename_and_dir(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name.to_string(), dir.to_string()),
        None => (path.to_string(), String::new()),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn format_commit_full_message(commit: &Commit) -> String {
    let body = commit.body.trim();
    if body.is_empty() {
        commit.summary.clone()
    } else {
        format!("{}\n\n{}", commit.summary, body)
    }
}

fn format_commit_timestamp(unix: i64) -> String {
    if unix <= 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default()
}

fn format_relative_age(unix: i64) -> String {
    if unix <= 0 {
        return String::new();
    }
    let now = chrono::Utc::now().timestamp();
    let delta = (now - unix).max(0);
    if delta < 60 {
        if is_zh() {
            "刚刚".into()
        } else {
            "now".into()
        }
    } else if delta < 3600 {
        format!("{}m", delta / 60)
    } else if delta < 86_400 {
        format!("{}h", delta / 3600)
    } else if delta < 86_400 * 30 {
        format!("{}d", delta / 86_400)
    } else if delta < 86_400 * 365 {
        format!("{}mo", delta / (86_400 * 30))
    } else {
        format!("{}y", delta / (86_400 * 365))
    }
}

fn parse_worktrees(output: &str) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut cur_branch: Option<String> = None;
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            if let Some(p) = cur_path.take() {
                let label = cur_branch.take().unwrap_or_else(|| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.display().to_string())
                });
                out.push((label, p));
            }
        } else if let Some(rest) = line.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("branch ") {
            let short = rest
                .trim()
                .strip_prefix("refs/heads/")
                .unwrap_or(rest.trim());
            cur_branch = Some(short.to_string());
        }
    }
    if let Some(p) = cur_path {
        let label = cur_branch.unwrap_or_else(|| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string())
        });
        out.push((label, p));
    }
    out
}

fn parse_numstat(output: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in output.lines() {
        let mut parts = line.split('\t');
        if let (Some(a), Some(r)) = (parts.next(), parts.next()) {
            added += a.trim().parse::<usize>().unwrap_or(0);
            removed += r.trim().parse::<usize>().unwrap_or(0);
        }
    }
    (added, removed)
}

#[allow(dead_code)]
fn _keep_entry_kind_ref(_: EntryKind) {}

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
