//! The source control panel body: four groups of file rows over the working
//! tree status, in the order git itself talks about them.
//!
//! The panel is rendered from `WorkingTreeStatus`, which knows the difference
//! between the index and the working tree. That is the whole reason the old
//! flat list had to go: it ran one `git diff HEAD`, so it could not tell a
//! staged change from an unstaged one and showed every row the letter `M`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, Context, Focusable as _, SharedString, TestSupportExt as _, Window, div,
    prelude::*, px, rems,
};

use lyrel_core::core::git::diff::MAX_RENDERED_FILES;
use lyrel_core::core::git::ops::GitOp;
use lyrel_core::core::git::status::{
    ChangeCode, DecoStatus, HeadState, RepoOperation, RepoPath, StatusEntry, WorkingTreeStatus,
};

use crate::ui::app::LyrelApp;
use crate::ui::right_panel::{
    META, META_MONO, ROW_INSET, SEARCH_H, action_strip, git_badge, info_chip,
};
use crate::ui::scm::ScmIntent;
use crate::ui::scm::data::status_of;
use crate::ui::scm::diff::DiffSource;
use crate::ui::scm::path::split_display_path;
use crate::ui::scm::state::{BranchInput, RepoKey, ScmGroup};
use crate::ui::scm::status::{status_color, status_glyph};
use crate::ui::scm::tree::{
    TreeNode, normalize_query, path_matches, tree_nodes, visible_node_rows,
};
use crate::ui::window_chrome::{CONTENT_INSET, TILE_GLYPH_XS, TILE_SIZE_XS};
use crate::ui::worktree_picker::worktree_submenu;
use lyrel_ui_base::host_ops::{HostId, SharedHost};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt, t_plural};
use lyrel_ui_base::rounding::{HAIRLINE, ROW_RADIUS, RoundedCorners as _, segment_corners};

/// Shared compact pitch for working-tree and commit-detail file rows.
///
/// A height, not a floor to pad past: the rows used to add 3px above and
/// below a 23px line box, so a file row stood 29 tall beside the 26px
/// directory rows of the same tree and the Files tab's 26px rows.
pub(super) const ROW_H: f32 = 26.;

/// The status letter's column, from `git_badge`. The group chevron sits in a
/// box no wider than this, flush with its leading edge, so the arrow stands
/// over the letters — its centre within a pixel of theirs.
///
/// This is `right_panel::BADGE_W` spelled out where the header can read it,
/// and the test below pins the two together. They are one column, and a column
/// drawn from two numbers is a column that will eventually be drawn from two
/// different numbers.
const BADGE_W: f32 = 10.;

/// The group header's disclosure chevron: an 8px mark in an 8px box, so the
/// label after it lands `8 + 6` = 14px past the text column.
pub(crate) const GROUP_CHEVRON: f32 = 8.;
const _: () = assert!(GROUP_CHEVRON <= BADGE_W && BADGE_W - GROUP_CHEVRON <= 2.);

/// One level of the tree view, the file tree's step: the Files panel and this
/// one draw the same directories, and the same depth should read the same.
const TREE_INDENT: f32 = 14.;

/// The key context the message box installs, and the one `ScmCommit` is
/// bound inside. The two are the same string on purpose: a binding whose
/// context nothing attaches is a binding that never fires.
pub(crate) const COMMIT_KEY_CONTEXT: &str = "ScmCommit";

/// Past this many, the branch switcher scrolls instead of growing.
const BRANCHES_IN_MENU: usize = 12;

/// Untracked files past this many start folded. A fresh clone of a repository
/// with a stale `.gitignore` can put thousands of them in front of the three
/// changes the user came to look at.
const UNTRACKED_AUTO_COLLAPSE: usize = 20;

/// The message box rests at 56px — room for a subject and the start of a body
/// — and grows with content from there.
const MSG_LINE: f32 = 20.;
const MSG_PAD_X: f32 = 10.;
const MSG_PAD_Y: f32 = 8.;
const MSG_MIN_H: f32 = 56.;
/// The ceiling, as `MSG_ROWS_MAX` bare lines. It is a rail, not a border-box
/// sum: the wrapper's own hairline and padding are not in it, so at the very
/// top of the box's growth the last row is clipped rather than framed.
const MSG_MAX_H: f32 = MSG_ROWS_MAX as f32 * MSG_LINE;

/// One line of input at rest inside the 56px box, growing into the message.
/// The box's resting height is the wrapper's floor, not the row count: a box
/// that stood six lines tall before anything was typed would push the file
/// list — the thing the panel is for — off the bottom of the panel.
const MSG_ROWS: usize = 1;
const MSG_ROWS_MAX: usize = 6;

/// The commit control: one frame, the label button and the chevron inside it,
/// and the glyph in the chevron.
///
/// A joined split control, sized like the panel's other controls rather than
/// stretched across it — the row it sits in reads "N staged" on the left and
/// offers this on the right, so it only has to be as wide as its label.
///
/// The frame follows [`ROW_H`], the panel's row pitch, so the control sits on the
/// same line grid as everything above and below it; it follows that constant
/// rather than restating it, because the two moving apart is the only way this
/// can go wrong.
///
/// The chevron half is a square cell of the same interior, so the divider falls
/// where the eye expects it rather than a couple of pixels early.
///
/// `COMMIT_GLYPH` is the group chevron's size: a caret is an affordance, not
/// content — it says "there is more here", and it says it at the same size as
/// every other small mark in the panel. Marks are px on purpose. The panel's
/// *type* is on the interface font scale and grows with it; a caret is chrome,
/// sized against the box it sits in.
const COMMIT_H: f32 = ROW_H;
const COMMIT_CHEVRON_W: f32 = COMMIT_H - 2.;
const COMMIT_GLYPH: f32 = 11.;
const COMMIT_RADIUS: gpui_kit::Pixels = px(6.);

/// The block pinned above the file list — branch, message, commit — reads as
/// one unit: 8px under the tab row, 10px between its three parts and 14px
/// before the first group.
///
/// On macOS the block starts flush under the tab row, the way Info does: the
/// branch is text centred in a 28px row, so it already sits ~7px down, level
/// with the top edge of the Files tab's search well (which does get an 8px
/// step, see `render_right_panel`). Elsewhere the tab row is inside the body
/// and the 8 is this block's.
const PINNED_TOP: f32 = if cfg!(target_os = "macos") { 0. } else { 8. };
const PINNED_GAP: f32 = 10.;
const PINNED_BOTTOM: f32 = 14.;

/// The pinned block's side inset: 2px further in than the lists' `CONTENT_INSET`, so
/// the message box and the commit control read as a panel of their own rather
/// than as rows of the list. The branch row pads a further `ROW_INSET`, which
/// puts its glyph at 22 — under the first tab label.
const PINNED_INSET: f32 = 14.;

/// The branch row's trailing refresh/sync tile, and the mark in it.
const BRANCH_TILE: f32 = 26.;
const BRANCH_TILE_GLYPH: f32 = 12.;

/// Space between two change groups, and the height of a group's header.
const GROUP_GAP: f32 = 16.;
const GROUP_HEADER_H: f32 = 22.;
/// Group headers are band labels: a half step under `META`, medium weight,
/// muted — the file names under them are what the panel is for.
const GROUP_HEADING: f32 = 11.5 / 16.;
/// A file row's name keeps at least this much before the directory beside it
/// has given up all of its width.
const NAME_FLOOR: f32 = 40.;

/// How long to wait before asking git again about a directory that answered
/// with nothing.
///
/// `scm_refresh` is safe to call every frame — it de-duplicates in-flight
/// probes and skips fresh ones. What it cannot do is notice that a probe came
/// back empty: a repository we never got a status for stays stale forever, so
/// without this the panel would start a new `git status` on every frame.
const PROBE_RETRY: Duration = Duration::from_secs(2);

/// How long "there is no repository here" is believed for. Long enough that
/// sitting in `/tmp` costs nothing, short enough that `git init` in the pane
/// below shows up without touching anything.
const NOT_A_REPO_RETRY: Duration = Duration::from_secs(10);

/// What the panel knows about the directory the active pane is sitting in.
pub(crate) enum RepoLookup {
    /// Nothing has answered yet — the tab's own probe is still out.
    Pending,
    NotARepo,
    Root(PathBuf),
}

impl LyrelApp {
    pub(crate) fn render_panel_scm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.scm_watch_status(cx);

        let Some((host, cwd)) = self.scm_pane_target(window, cx) else {
            let title = self.panel_title(t(L10nKey::PanelScmTitle), None, None, window, cx);
            let body = self.panel_empty(
                t(L10nKey::PanelNoWorkingDirectory),
                Some(t(L10nKey::PanelNoWorkingDirectoryHint)),
                cx,
            );
            return self.scm_shell(title, body);
        };

        let root = match self.scm_repo_root(&host, &cwd, cx) {
            RepoLookup::Pending => {
                let title = self.panel_title(t(L10nKey::PanelScmTitle), None, None, window, cx);
                let body = self.panel_empty(t(L10nKey::PanelLoading), None, cx);
                return self.scm_shell(title, body);
            }
            RepoLookup::NotARepo => {
                let title = self.panel_title(t(L10nKey::PanelScmTitle), None, None, window, cx);
                let body = self.panel_empty(
                    t(L10nKey::PanelNotAGitRepo),
                    Some(t(L10nKey::PanelNotAGitRepoHint)),
                    cx,
                );
                return self.scm_shell(title, body);
            }
            RepoLookup::Root(root) => root,
        };

        self.scm.follow_pane(RepoKey {
            host: host.id(),
            root,
        });
        let Some(context) = self.scm.repository_context(cx) else {
            let title = self.panel_title(t(L10nKey::PanelScmTitle), None, None, window, cx);
            let body = self.panel_empty(t(L10nKey::PanelLoading), None, cx);
            return self.scm_shell(title, body);
        };
        let (repo, host, _) = context.into_parts();
        self.scm_probe(&host, &repo.root, cx);
        let Some(status) = self.scm_seen_status(repo.host, &repo.root, cx) else {
            let title = self.panel_title(t(L10nKey::PanelScmTitle), None, None, window, cx);
            let body = self.panel_empty(t(L10nKey::PanelLoading), None, cx);
            return self.scm_shell(title, body);
        };

        let count = (status.total_entries > 0).then(|| status.total_entries.to_string());
        let title = self.panel_title(t(L10nKey::PanelScmTitle), count, None, window, cx);
        let branch = self.scm_branch_row(&repo, &status, window, cx);
        let naming = self.scm_new_branch_row(&repo, cx);
        let switching = self.scm_checkout_branch_row(&repo, cx);
        let commit = self.scm_commit_box(&repo, &status, window, cx);
        let buttons = self.scm_commit_buttons(&repo, &status, cx);
        let mut pinned = vec![branch];
        pinned.extend(naming);
        pinned.extend(switching);
        pinned.push(commit);
        pinned.push(buttons);
        // A commit's detail replaces the working tree's, so the two can never
        // be on screen claiming to be the same thing.
        self.scm.refresh_detail(cx);
        let detail = self.scm.detail().cloned();
        let body = match detail.as_ref() {
            Some(detail) => self.render_commit_detail(detail, window, cx),
            None if status.is_clean() => self.panel_empty(
                t(L10nKey::PanelNoChanges),
                Some(t(L10nKey::PanelNoChangesHint)),
                cx,
            ),
            None => {
                // Pinned with the rest, so the filter stays in reach however
                // far down the list has been scrolled. The blocks above carry
                // their own spacing and the list starts flush ("none above
                // the first" group), so the filter brings the pause under it
                // itself — the Files tab's 10 between its search and the tree.
                // Without it the first group header sat on the field's edge
                // while 14 stood above it.
                pinned.push(
                    div()
                        .pb(px(PINNED_GAP))
                        .child(self.scm_filter_row(window, cx))
                        .into_any_element(),
                );
                self.scm_groups(&repo, &status, window, cx)
            }
        };
        let history = self.render_graph_section(&repo, window, cx);
        self.scm_shell_full(title, pinned, body, history)
    }

    /// The repository line: which branch, how far from its upstream, and one
    /// button to close the gap.
    ///
    /// A row of its own rather than the title's trailing slot. Off macOS the
    /// tab tiles render *after* that slot, and a branch name is the elastic
    /// element here — it would be the first thing squeezed. `render_sftp_
    /// breadcrumb` sets the same precedent.
    fn scm_branch_row(
        &mut self,
        repo: &RepoKey,
        status: &WorkingTreeStatus,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.scm.load_branches(repo, cx);
        let mono = cx.theme().mono_font_family.clone();
        let theme = cx.theme();
        let (warning, muted, fg) = (theme.warning, theme.muted_foreground, theme.foreground);
        let detached = matches!(status.head, HeadState::Detached { .. });
        let branch: SharedString = head_label(&status.head).into();
        let branch_font = gpui_kit::Font {
            family: if detached {
                mono.clone()
            } else {
                theme.font_family.clone()
            },
            weight: gpui_kit::FontWeight::MEDIUM,
            ..Default::default()
        };
        let rem = window.rem_size().as_f32();
        // Two 0.75rem icons, two 0.25rem gaps, and 0.25rem padding per side.
        let branch_label_width = crate::ui::tab_strip::measure_text(
            window.text_system(),
            &branch_font,
            rem * 0.75,
            &branch,
        );
        let branch_width = px((branch_label_width.ceil() + rem * 2.5).min(rem * 5.5));
        // The same helper `scm_push`'s guard asks, so the tile and the toast
        // cannot answer differently about the same HEAD.
        let unpushable = pushable_branch(&status.head).err();
        let busy = self.scm_network_busy(repo, cx);

        let mut notes: Vec<AnyElement> = Vec::new();
        if detached {
            notes.push(info_chip(
                t(L10nKey::ScmDetached),
                warning.opacity(0.16),
                warning,
                &mono,
            ));
        }
        if let Some(op) = status.operation {
            notes.push(info_chip(
                t(operation_label(op)),
                warning.opacity(0.16),
                warning,
                &mono,
            ));
        }
        // Armed-amend is a mode you can forget you are in, which puts it in the
        // same class as `detached` and a rebase in progress above — so it gets
        // their tint, not a chip of its own invention.
        if self.scm.amend() {
            notes.push(info_chip(
                t(L10nKey::ScmAmendBadge),
                warning.opacity(0.16),
                warning,
                &mono,
            ));
        }
        if let Some(text) = tracking_chip(
            status.upstream.as_deref(),
            status.ahead_behind,
            unpushable.is_none(),
        )
        .filter(|_| status.upstream.is_some())
        {
            notes.push(branch_note(&text, muted, &mono));
        }

        h_flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            // The compact triggers and sync button fit on one line.
            .min_h(rems(28. / 16.))
            .mt(px(PINNED_TOP))
            .pl(px(PINNED_INSET))
            .pr(px(PINNED_INSET))
            .child(
                div()
                    .w(branch_width)
                    .min_w(rems(2.5))
                    .flex_shrink_1()
                    .child(
                        Button::new("scm-branch")
                            .ghost()
                            .xsmall()
                            .compact()
                            .icon(Icon::empty().path("icons/git-branch.svg").text_color(muted))
                            .accessibility_label(branch.clone())
                            .tooltip(branch.clone())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(branch_font.weight)
                                    .font_family(branch_font.family)
                                    .child(branch),
                            )
                            .dropdown_caret(true)
                            .w_full()
                            .h_6()
                            .px_1()
                            .rounded(gpui_kit::component::button::ButtonRounded::Small)
                            .text_color(fg)
                            .dropdown_menu_with_anchor(
                                gpui_kit::Anchor::TopLeft,
                                self.scm_branch_menu(repo, status, cx),
                            ),
                    ),
            )
            // Status chips use the remaining space, not the controls' budget.
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .justify_end()
                    .gap_1()
                    .overflow_hidden()
                    .children(notes),
            )
            .child(
                crate::ui::window_chrome::chrome_tile_sized(
                    Button::new("scm-sync").icon(if busy {
                        Icon::new(IconName::LoaderCircle)
                    } else {
                        Icon::empty().path("icons/git-sync.svg")
                    }),
                    BRANCH_TILE,
                    BRANCH_TILE_GLYPH,
                    false,
                    cx,
                )
                .rounded(px(6.))
                .flex_none()
                // With no branch to move the tile could only ever lose (#545):
                // upstream is None at a detached or unborn HEAD by definition,
                // so sync degenerates into scm_push, which has nothing to
                // send. Say that on the tooltip instead of promising "Publish
                // Branch" — the one thing a detached HEAD cannot do — and let
                // the key binding, palette and compound-verb paths toast the
                // same reason from inside scm_push.
                .disabled(busy || unpushable.is_some())
                .tooltip(match unpushable {
                    Some(reason) => t(reason),
                    None if status.upstream.is_some() => t(L10nKey::ScmSync),
                    None => t(L10nKey::ScmPublishBranch),
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_scm_action(ScmIntent::Sync, window, cx);
                })),
            )
            .into_any_element()
    }

    /// Whether a network operation against this repository is still running.
    ///
    /// Asks the slot counter `run_git_op` claims from, which is the operation
    /// itself rather than a proxy for it: the epoch moves for a `.git` event
    /// or a file save too, so watching that would drop the spinner in the
    /// middle of a slow push.
    ///
    /// Read through `try_global`, never `default_global` — this runs from
    /// `render`, and taking the global mutably there queues a global-observer
    /// effect on every frame.
    fn scm_network_busy(&self, repo: &RepoKey, cx: &gpui_kit::App) -> bool {
        cx.try_global::<crate::ui::scm::data::ScmData>()
            .is_some_and(|data| data.network_slots(repo.host, &repo.root) > 0)
    }

    fn scm_branch_menu(
        &self,
        repo: &RepoKey,
        status: &WorkingTreeStatus,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static + use<>
    {
        let app = cx.entity().downgrade();
        let repo = repo.clone();
        let current = match &status.head {
            HeadState::Branch { name, .. } | HeadState::Unborn { branch: name } => name.clone(),
            HeadState::Detached { .. } => String::new(),
        };
        let branches = self.scm.branches(&repo).to_vec();
        let unpushable = pushable_branch(&status.head).is_err();
        let workspace = self.workspace;
        let host = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, repo.host);

        move |menu, window, cx| {
            let mut menu = menu.min_w(px(200.));
            // Past a dozen the list stops being scannable, so it scrolls
            // rather than growing taller than the window.
            if branches.len() > BRANCHES_IN_MENU {
                menu = menu.scrollable(true).max_h(px(300.));
            }
            for name in &branches {
                let is_current = *name == current;
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(is_current)
                        .disabled(is_current)
                        .on_click({
                            let app = app.clone();
                            let repo = repo.clone();
                            let name = name.clone();
                            move |_, window, cx| {
                                let _ = app.update(cx, |this, cx| {
                                    this.scm_op(
                                        repo.clone(),
                                        GitOp::CheckoutBranch { name: name.clone() },
                                        window,
                                        cx,
                                    )
                                });
                            }
                        }),
                );
            }
            menu = menu
                .separator()
                .item(PopupMenuItem::new(t(L10nKey::ScmCreateBranch)).on_click({
                    let app = app.clone();
                    move |_, window, cx| {
                        let _ = app.update(cx, |this, cx| {
                            this.scm.begin_branch_input(BranchInput::Create, window, cx)
                        });
                    }
                }));
            for (label, intent) in [
                (L10nKey::ScmFetch, ScmIntent::Fetch),
                (L10nKey::ScmPull, ScmIntent::Pull),
                (L10nKey::ScmPush, ScmIntent::Push),
            ] {
                menu = menu.item(
                    PopupMenuItem::new(t(label))
                        // Fetch works from any HEAD, and Pull fails loud out
                        // of git itself; a Push from a HEAD with no branch to
                        // move is the one item that could only die in
                        // scm_push's guard (#545).
                        .disabled(unpushable && matches!(intent, ScmIntent::Push))
                        .on_click({
                            let app = app.clone();
                            move |_, window, cx| {
                                let _ = app
                                    .update(cx, |this, cx| this.run_scm_action(intent, window, cx));
                            }
                        }),
                );
            }
            // The 工作树 submenu the status bar's checkout menu appends the
            // identical one, so both Git surfaces list the same checkouts.
            let menu = menu.separator();
            worktree_submenu(menu, window, cx, &app, &repo, workspace, host.as_ref())
        }
    }

    /// The inline "name your branch" row.
    ///
    /// A text input rather than a dialog: `window.prompt` can only offer
    /// buttons, and the project has no modal component to reach for. The file
    /// tree names new files the same way.
    fn scm_new_branch_row(&mut self, repo: &RepoKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.scm.branch_input(BranchInput::Create).cloned()?;
        let repo = repo.clone();
        Some(
            h_flex()
                .id("scm-new-branch")
                .flex_none()
                .items_center()
                // Every input row in the panel is 30px, and the field inside
                // it is the `.xsmall()` one that height was derived from.
                .h(px(SEARCH_H))
                .px(px(PINNED_INSET))
                .child(div().flex_1().min_w_0().child(Input::new(&input).xsmall()))
                .on_key_down(
                    cx.listener(move |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                        match ev.keystroke.key.as_str() {
                            "escape" => {
                                this.scm.cancel_branch_input(BranchInput::Create);
                                cx.notify();
                            }
                            "enter" => {
                                let op = this.scm.submit_branch_input(BranchInput::Create, cx);
                                cx.notify();
                                if let Some(op) = op {
                                    this.scm_op(repo.clone(), op, window, cx);
                                }
                            }
                            _ => {}
                        }
                    }),
                )
                .into_any_element(),
        )
    }

    /// The inline "switch to which branch" row, twin of [`Self::scm_new_branch_row`].
    fn scm_checkout_branch_row(
        &mut self,
        repo: &RepoKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let input = self.scm.branch_input(BranchInput::Checkout).cloned()?;
        let repo = repo.clone();
        Some(
            h_flex()
                .id("scm-checkout-branch")
                .flex_none()
                .items_center()
                .h(px(SEARCH_H))
                .px(px(PINNED_INSET))
                .child(div().flex_1().min_w_0().child(Input::new(&input).xsmall()))
                .on_key_down(
                    cx.listener(move |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                        match ev.keystroke.key.as_str() {
                            "escape" => {
                                this.scm.cancel_branch_input(BranchInput::Checkout);
                                cx.notify();
                            }
                            "enter" => {
                                let op = this.scm.submit_branch_input(BranchInput::Checkout, cx);
                                cx.notify();
                                // Git still validates the name and reports errors
                                // through the existing operation/notification path.
                                if let Some(op) = op {
                                    this.scm_op(repo.clone(), op, window, cx);
                                }
                            }
                            _ => {}
                        }
                    }),
                )
                .into_any_element(),
        )
    }

    /// The message box.
    ///
    /// `key_context` rather than a focus trap: `secondary-enter` is
    /// `ToggleFullscreen` at the window level, and the two coexist because
    /// gpui resolves a keystroke by walking outwards from the focused node —
    /// the narrow context wins while the box has focus, and the window keeps
    /// the chord everywhere else.
    ///
    /// A hairline and no fill, like every other framed thing in the panel.
    /// Focus recolours the same hairline to `theme.ring` rather than adding
    /// anything: a border that appears on focus would move the text by a pixel
    /// every time the box was clicked, because gpui measures border-box.
    fn scm_commit_box(
        &mut self,
        repo: &RepoKey,
        status: &WorkingTreeStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let input = self
            .scm
            .commit_input(repo, status, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        div()
            .key_context(COMMIT_KEY_CONTEXT)
            .flex_none()
            .px(px(PINNED_INSET))
            .pt(px(PINNED_GAP))
            .child(
                div()
                    // `MSG_MIN_H` is `panel_search`'s height and the paddings
                    // are what get it there; see the constants. The maximum is
                    // a rail rather than the truth — in auto-grow mode the
                    // input sizes itself off its row count, so `MSG_ROWS_MAX`
                    // is what actually stops it, and this holds the shape if it
                    // ever measures itself differently.
                    .min_h(px(MSG_MIN_H))
                    .max_h(px(MSG_MAX_H))
                    .rounded(ROW_RADIUS)
                    // Half a rung, not a whole one. The hover step is what a
                    // row wears when the pointer is on it — a transient state —
                    // and the message box wears its fill all the time, so at
                    // full strength it read as the loudest thing on an idle
                    // panel. Focus then takes the whole rung, which keeps the
                    // two apart without a ring: the caret already says where
                    // the keystrokes go, and the fill only has to say which
                    // shape owns them.
                    .bg(gpui_kit::rgb(match focused {
                        true => sf.hover,
                        false => field_fill(sf),
                    }))
                    .px(px(MSG_PAD_X))
                    .py(px(MSG_PAD_Y))
                    // `.xsmall()` is also what sets the box's height, because
                    // it is the size whose `input_py` is zero — see the
                    // `MSG_*` constants.
                    .child(Textarea::new(&input).appearance(false).xsmall()),
            )
            .into_any_element()
    }

    /// The line under the message box: what is staged on the left, what to do
    /// about it on the right.
    ///
    /// One split control, not a bar across the panel: the label button and the
    /// chevron share a single hairline frame with a 1px divider between them,
    /// and the pair is only as wide as the label. Right-aligned, with the
    /// count it acts on reading along the same line.
    ///
    /// An available commit is the panel's primary action. Empty/disabled
    /// controls stay neutral rather than advertising an action that cannot run.
    fn scm_commit_buttons(
        &self,
        repo: &RepoKey,
        status: &WorkingTreeStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let plan = commit_plan(status, self.scm.amend(), self.scm.draft(repo));
        let repo_for_button = repo.clone();
        let live = plan.enabled;
        let staged = status.staged().count();
        let muted = cx.theme().muted_foreground;
        let paint = commit_paint(live, cx);
        h_flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(PINNED_INSET))
            .pt(px(PINNED_GAP))
            .pb(px(PINNED_BOTTOM))
            // The reading the button acts on, in the row it acts from. It
            // gives way first: a long count is still a count, and the control
            // beside it is the thing that has to keep its shape.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(META))
                    .text_color(muted)
                    .child(t_plural(L10nKey::ScmStagedFileCount, staged, &[])),
            )
            .child(
                // Filled, not outlined, and for the same reason the message box
                // above it is: nothing else in this panel wears a border, and a
                // hairline box sitting on the panel's own fill reads as raised
                // — a shadow nobody drew.
                //
                // The frame owns the fill, the rounding *and* the hover, so the
                // control lights as one shape. Letting each half light itself
                // is what a split button conventionally does, but this one has
                // no outline around either half and a seam only a pixel wide:
                // half a lit pill reads as a paint bug rather than as "this is
                // the part you are on". The halves still carry
                // `segment_corners` so their own hit shapes stay inside the
                // frame's radius — `overflow_hidden` would do that too, and
                // would take the chevron's popup menu with it.
                //
                // Committable, the whole frame inverts — ink fill, surface
                // label — which is the one prominent shape on the panel. With
                // nothing to commit it sinks back to the message box's faint
                // fill, so it never advertises an action that cannot run.
                h_flex()
                    .flex_none()
                    .items_center()
                    .h(px(COMMIT_H))
                    .rounded(COMMIT_RADIUS)
                    .bg(paint.fill)
                    .hover(move |s| s.bg(paint.hover))
                    .child(
                        // `xsmall` is the token that sets a `Button`'s label to
                        // `META`, and a control's label is what `META` is for:
                        // the branch trigger above is `.small()` because it
                        // shows a *value*, and this one shows a verb. The
                        // padding and the height are set below, so the size
                        // token is doing nothing here but choosing the type.
                        Button::new("scm-commit")
                            // A custom variant, not `.ghost()`: the frame is
                            // already painted at the ramp's hover rung, and a
                            // ghost hovers to a colour close enough to it that
                            // the pointer would get no answer. This walks the
                            // same two rungs the file rows walk.
                            .custom(commit_half(paint.ink, cx))
                            .xsmall()
                            .label(t(plan.label))
                            .h_full()
                            .px(px(12.))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .rounded_corners(segment_corners(0, 2, COMMIT_RADIUS, HAIRLINE))
                            // The ink is named here rather than left to the
                            // variant, so the disabled half greys out: it lands
                            // over the variant's own paint because
                            // `refine_style` runs after everything the variant
                            // does.
                            .text_color(if live { paint.ink } else { muted })
                            .disabled(!live)
                            .when(!live, |b| b.tooltip(t(plan.reason)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.scm_commit(
                                    repo_for_button.clone(),
                                    this.scm.amend(),
                                    None,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    // The seam is a short rule in the label's own ink, inset
                    // from both edges so it reads as a divider inside one shape
                    // rather than a cut through it. A div rather than
                    // `border_l_1` on the chevron, because a ghost `Button`
                    // repaints its border colour transparent in every state it
                    // has and the seam would vanish under the pointer.
                    .child(
                        div()
                            .flex_none()
                            .w(px(0.5))
                            .h(px(COMMIT_H - 12.))
                            .bg(paint.seam),
                    )
                    .child(self.scm_commit_menu(repo, paint.ink, cx)),
            )
            .into_any_element()
    }

    /// The chevron half of the split control.
    ///
    /// Never disabled, whatever the button beside it is doing: stash and amend
    /// still mean something with nothing staged, and this is the only way to
    /// reach them.
    fn scm_commit_menu(
        &self,
        repo: &RepoKey,
        ink: gpui_kit::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let amend = self.scm.amend();
        Button::new("scm-commit-menu")
            .custom(commit_half(ink, cx))
            .icon(Icon::new(IconName::ChevronDown))
            // `Button` sizes an icon off its own `Size`, so the glyph is asked
            // for by way of the size that produces it — the same conversion
            // `chrome_tile_sized` does.
            .with_size(px(
                COMMIT_GLYPH / crate::ui::window_chrome::BUTTON_ICON_SCALE
            ))
            .w(px(COMMIT_CHEVRON_W))
            .h_full()
            .rounded_corners(segment_corners(1, 2, COMMIT_RADIUS, HAIRLINE))
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, {
                let app = cx.entity().downgrade();
                let repo = repo.clone();
                move |menu, _window, _cx| {
                    let mut menu = menu.min_w(px(190.));
                    for (label, intent) in [
                        (L10nKey::ScmCommitButton, ScmIntent::Commit),
                        (L10nKey::ScmCommitAndPush, ScmIntent::CommitAndPush),
                        (L10nKey::ScmCommitAndSync, ScmIntent::CommitAndSync),
                    ] {
                        menu = menu.item(PopupMenuItem::new(t(label)).on_click({
                            let app = app.clone();
                            move |_, window, cx| {
                                let _ = app
                                    .update(cx, |this, cx| this.run_scm_action(intent, window, cx));
                            }
                        }));
                    }
                    menu = menu.separator().item(
                        // A menu item rather than a checkbox row: the panel is
                        // 260px wide, and the armed state already shows up in the
                        // button's label and in the chip on the branch row.
                        PopupMenuItem::new(t(L10nKey::ScmAmendLastCommit))
                            .checked(amend)
                            .on_click({
                                let app = app.clone();
                                move |_, _window, cx| {
                                    let _ = app.update(cx, |this, cx| {
                                        this.scm.toggle_amend();
                                        cx.notify();
                                    });
                                }
                            }),
                    );
                    menu.separator()
                        .item(PopupMenuItem::new(t(L10nKey::ScmStashAll)).on_click({
                            let app = app.clone();
                            let repo = repo.clone();
                            move |_, window, cx| {
                                let _ = app.update(cx, |this, cx| {
                                    this.scm_stash_all(repo.clone(), window, cx)
                                });
                            }
                        }))
                }
            })
            .into_any_element()
    }

    /// Title over a scrolling body, with the panel's own scroll handle.
    ///
    /// Not `panel_scroll`: that one owns `right_panel.scroll`, and the rows
    /// that land between the title and the list in later steps have to stay
    /// pinned while the list moves under them.
    fn scm_shell(&self, title: AnyElement, body: AnyElement) -> AnyElement {
        self.scm_shell_with(title, Vec::new(), body)
    }

    /// `pinned` rows sit between the title and the list and do not scroll:
    /// the message box has to stay reachable however far down the files go.
    fn scm_shell_with(
        &self,
        title: AnyElement,
        pinned: Vec<AnyElement>,
        body: AnyElement,
    ) -> AnyElement {
        self.scm_shell_full(title, pinned, body, None)
    }

    /// …and `footer` is the history section, which scrolls on its own.
    ///
    /// The four bands sit flush on the panel with nothing between them — no
    /// gutter, no fill, no rounded blocks. What separates them is the same
    /// thing that separates every other stack of rows in the right panel: the
    /// rows' own insets and the pause between them. Each band keeps its own
    /// `CONTENT_INSET`, so the panel's text column stays one column from the
    /// title to the last commit in the history.
    fn scm_shell_full(
        &self,
        title: AnyElement,
        pinned: Vec<AnyElement>,
        body: AnyElement,
        footer: Option<AnyElement>,
    ) -> AnyElement {
        let scroller = div()
            .id("panel-scm-body")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scm.scroll)
            .child(body);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(title)
            .children(pinned)
            .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                "panel-scm-scrollbar",
                scroller,
                &self.scm.scroll,
            ))
            .children(footer)
            .into_any_element()
    }

    /// The host and directory the panel is looking at.
    pub(crate) fn scm_pane_target(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(SharedHost, PathBuf)> {
        let leaf = self.context_pane(window, cx)?;
        let view = leaf.read(cx);
        if let Some(cwd) = view.effective_host_cwd() {
            return Some((view.host(cx)?, cwd));
        }
        // Native-SSH panes live inside a local workspace (`host_id == LOCAL`)
        // while their shell and working directory live on the remote server.
        // Route SCM git probes through `SftpHost` on that pane's SSH link so
        // the Changes panel works without requiring a full remote workspace.
        if view
            .remote_context()
            .is_some_and(|ctx| ctx.kind == crate::daemon::protocol::RemoteKind::NativeSsh)
        {
            let cwd = view.cwd()?;
            let route =
                crate::legacy_terminal::route::SftpRoute::new(view.pane_id, view.workspace().cloned());
            let id = lyrel_ui_base::host_ops::HostId::from_connection_key(&route.connection_key());
            let host =
                lyrel_ui_base::host_registry::HostRegistry::get(cx, id).unwrap_or_else(|| {
                    let host: SharedHost =
                        std::sync::Arc::new(crate::ui::sftp_host::SftpHost::new(route));
                    lyrel_ui_base::host_registry::HostRegistry::insert(cx, host.clone());
                    host
                });
            return Some((host, cwd));
        }
        None
    }

    /// Turn the pane's directory into the repository root every write has to
    /// run from.
    ///
    /// Pathspecs out of `status --porcelain=v2` are relative to the root, so
    /// running `git add` from a subdirectory would name the wrong files. The
    /// root is also the cache key, which is what lets two panes in two
    /// subdirectories of one repository share a single status.
    ///
    /// Prefer the pane cache's working-tree root, refreshed at command and cwd
    /// boundaries, rather than its project home (which differs in a linked
    /// worktree). Fall back to an independent `rev-parse` for panes without
    /// shell integration.
    pub(crate) fn scm_repo_root(
        &mut self,
        host: &SharedHost,
        cwd: &Path,
        cx: &mut Context<Self>,
    ) -> RepoLookup {
        let id = host.id();
        if let Some(root) = cx
            .try_global::<crate::ui::scm::status_cache::GitStatusCache>()
            .and_then(|cache| cache.repo_root_for(id, cwd))
        {
            return RepoLookup::Root(root.to_path_buf());
        } else if cx
            .try_global::<crate::ui::scm::status_cache::GitStatusCache>()
            .is_some_and(|cache| cache.known_repo_for(id, cwd) == Some(None))
        {
            return RepoLookup::NotARepo;
        }
        let key = (id, cwd.to_path_buf());
        match self.scm.roots.get(&key) {
            Some((_, Some(root))) => return RepoLookup::Root(root.clone()),
            // "Not a repository" is re-asked now and then, because `git init`
            // in the pane below has to start showing up without a restart.
            Some((at, None)) if at.elapsed() < NOT_A_REPO_RETRY => return RepoLookup::NotARepo,
            _ => {}
        }
        if !self.scm.root_lookups.insert(key.clone()) {
            return RepoLookup::Pending;
        }
        let dir = cwd.to_path_buf();
        lyrel_ui_base::host_ops::HostOps::run(
            host.clone(),
            cx,
            move |h| {
                // Asked separately from the status probe, and asked first: the
                // answer is what everything else is keyed by, it is the same
                // for every pane in the tree, and it is a ref lookup rather
                // than a walk of the working tree.
                lyrel_core::core::git::git(
                    h,
                    &dir,
                    &["rev-parse", "--path-format=absolute", "--show-toplevel"],
                )
            },
            move |this, out, cx| {
                this.scm.root_lookups.remove(&key);
                // In the spelling everything else keys by: Git for Windows
                // answers `C:/Users/…` and this root is what the panel, the
                // commit detail and `ScmData` all compare against a path the
                // OS spelled. Only for a repository on this machine — a remote
                // root is native over there and every write below runs `git`
                // from it on that box. See `lyrel_core::core::path_spelling`.
                let root = out
                    .as_deref()
                    .and_then(|s| s.lines().next())
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(|l| lyrel_core::core::path_spelling::spelling_on_buf(id, l));
                this.scm.roots.insert(key, (Instant::now(), root));
                cx.notify();
            },
        );
        RepoLookup::Pending
    }

    /// `scm_refresh` with a floor under how often a fruitless probe repeats.
    fn scm_probe(&mut self, host: &SharedHost, root: &Path, cx: &mut Context<Self>) {
        let key = (host.id(), root.to_path_buf());
        if status_of(cx, host.id(), root).is_none() {
            let now = Instant::now();
            match self.scm.probe_attempt.get(&key) {
                Some(at) if now.duration_since(*at) < PROBE_RETRY => return,
                _ => {
                    self.scm.probe_attempt.insert(key, now);
                }
            }
        }
        self.scm_refresh(host.clone(), root.to_path_buf(), cx);
    }

    /// Read the status and record which one this frame drew, so the watcher
    /// below can tell a real change from its own noise.
    fn scm_seen_status(
        &mut self,
        host: HostId,
        root: &Path,
        cx: &mut Context<Self>,
    ) -> Option<Arc<WorkingTreeStatus>> {
        let status = status_of(cx, host, root);
        self.scm.seen = Some((
            (host, root.to_path_buf()),
            status.as_ref().map_or(0, |s| Arc::as_ptr(s) as usize),
        ));
        status
    }

    /// Re-render when a probe lands.
    ///
    /// The subscription has to compare before it notifies. `scm_refresh`
    /// reaches for `ScmData` through `default_global`, which fires the global
    /// observers whether or not anything changed — and it is called from
    /// `render`. An unconditional `cx.notify()` here would therefore ask for a
    /// frame from inside a frame, forever.
    fn scm_watch_status(&mut self, cx: &mut Context<Self>) {
        if self.scm.watch.is_some() {
            return;
        }
        self.scm.watch = Some(
            cx.observe_global::<crate::ui::scm::data::ScmData>(|this, cx| {
                let Some((key, seen)) = this.scm.seen.clone() else {
                    return;
                };
                let now = status_of(cx, key.0, &key.1).map_or(0, |s| Arc::as_ptr(&s) as usize);
                if now != seen {
                    this.scm.seen = Some((key, now));
                    cx.notify();
                }
            }),
        );
    }

    fn scm_groups(
        &mut self,
        repo: &RepoKey,
        status: &Arc<WorkingTreeStatus>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Groups are told apart by the pause between them, not by a rule:
        // 16px, and none above the first. Inside a group every row — header
        // included — sits 1px from the next, so two hovered neighbours read
        // as two fills rather than one long one.
        let query = self.scm_filter_query(cx);
        let tree = cx
            .global::<lyrel_ui_base::config::Config>()
            .scm_changes_tree;
        let row_h = f32::from(window.rem_size()) * (ROW_H / 16.);
        let mut matched = 0;
        let mut list = v_flex()
            .px(px(CONTENT_INSET))
            .pb(px(12.))
            .gap(px(GROUP_GAP));
        for group in ScmGroup::ORDER {
            // Filtered before anything else reads it, so the header's count
            // and its stage/discard-all act on what is on screen — a
            // "discard all" that also reached the files the filter hid would
            // be the one surprise this panel cannot take back.
            let entries: Vec<&StatusEntry> = status
                .entries
                .iter()
                .filter(|e| in_group(e, group))
                .filter(|e| {
                    query
                        .as_deref()
                        .is_none_or(|q| path_matches(e.path.as_str(), q))
                })
                .collect();
            if entries.is_empty() {
                continue;
            }
            matched += entries.len();
            let collapsed = self.scm.group_collapsed(group, entries.len());
            let shown = entries.len().min(MAX_RENDERED_FILES);
            let has_more = entries.len() > shown;
            let filtering = query.is_some();
            let nodes = tree.then(|| tree_nodes(entries[..shown].iter().map(|e| e.path.as_str())));
            let visible_child_rows = if let Some(nodes) = &nodes {
                visible_node_rows(nodes, &|key| {
                    !filtering && self.scm.folded_dirs.contains(&(group, key.to_string()))
                }) + usize::from(has_more)
            } else {
                shown + usize::from(has_more)
            };
            let disclosure_id = SharedString::from(format!(
                "scm-group-disclosure-{:?}-{}-{group:?}",
                repo.host,
                repo.root.display()
            ));
            let group_state = crate::ui::tree_disclosure::sample(
                disclosure_id,
                !collapsed,
                visible_child_rows,
                window,
                cx,
            );
            let mut block = v_flex().gap(px(1.)).child(self.scm_group_header(
                repo,
                group,
                &entries,
                collapsed,
                group_state.progress,
                cx,
            ));
            if group_state.show_children {
                let mut children_col = v_flex().gap(px(1.));
                if let Some(nodes) = &nodes {
                    for node in nodes {
                        children_col = children_col.child(self.scm_render_tree_node(
                            repo, group, &entries, node, filtering, row_h, window, cx,
                        ));
                    }
                } else {
                    for entry in entries.iter().take(shown) {
                        children_col =
                            children_col.child(self.scm_file_row(repo, group, entry, None, cx));
                    }
                }
                if has_more {
                    children_col = children_col.child(self.scm_note(
                        t_plural(L10nKey::PanelMoreChangedFiles, entries.len() - shown, &[]),
                        cx,
                    ));
                }
                let natural_h =
                    visible_child_rows as f32 * row_h + visible_child_rows.saturating_sub(1) as f32;
                let subtree_id = SharedString::from(format!("scm-group-subtree-{group:?}"));
                block = block.child(crate::ui::tree_disclosure::wrap_children(
                    subtree_id,
                    group_state,
                    natural_h,
                    children_col,
                ));
            }
            list = list.child(block);
        }
        if query.is_some() && matched == 0 {
            list = list.child(self.scm_note(t(L10nKey::ScmNoMatchingChanges).to_string(), cx));
        }
        if status.truncated {
            list = list.child(self.scm_note(
                t_fmt(
                    L10nKey::ScmTooManyChanges,
                    &[
                        ("shown", &status.entries.len().to_string()),
                        ("total", &status.total_entries.to_string()),
                    ],
                ),
                cx,
            ));
        }
        list.into_any_element()
    }

    /// The filter over the changed files, with the list/tree switch at its
    /// end.
    ///
    /// A standing field, like the Files panel's, rather than one behind a
    /// tile like the history's: the list is what this panel is for, and a
    /// run that touched sixty files is exactly when nobody wants to go
    /// looking for how to narrow it.
    fn scm_filter_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = match self.scm.filter.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t(L10nKey::ScmFilterChanges))
                });
                // An `InputState` is its own entity; without this the list
                // would never hear about the text typed into it.
                self.scm.filter_sub =
                    Some(
                        cx.subscribe_in(&input, window, |_this, _input, ev, _window, cx| {
                            if matches!(ev, gpui_kit::component::input::InputEvent::Change) {
                                cx.notify();
                            }
                        }),
                    );
                self.scm.filter = Some(input.clone());
                input
            }
        };
        let tree = cx
            .global::<lyrel_ui_base::config::Config>()
            .scm_changes_tree;
        // The tile shows where it goes, not where you are — the rows under it
        // already say which view this is.
        let (glyph, tip) = match tree {
            true => ("icons/list-flat.svg", t(L10nKey::ScmViewAsList)),
            false => ("icons/list-tree.svg", t(L10nKey::ScmViewAsTree)),
        };
        let toggle = crate::ui::window_chrome::chrome_tile_sized(
            Button::new("scm-changes-view").icon(Icon::empty().path(glyph)),
            crate::ui::window_chrome::TILE_SIZE_SM,
            crate::ui::window_chrome::TILE_GLYPH_SM,
            false,
            cx,
        )
        .rounded_md()
        .tooltip(tip)
        .on_click(cx.listener(|this, _, _window, cx| this.scm_toggle_changes_tree(cx)))
        .into_any_element();
        self.panel_search_with(&input, Some(toggle), cx)
    }

    /// The filter box's text, if it has any.
    fn scm_filter_query(&self, cx: &gpui_kit::App) -> Option<String> {
        normalize_query(&self.scm.filter.as_ref()?.read(cx).value())
    }

    #[allow(clippy::too_many_arguments)]
    fn scm_render_tree_node(
        &self,
        repo: &RepoKey,
        group: ScmGroup,
        entries: &[&StatusEntry],
        node: &TreeNode,
        filtering: bool,
        row_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            TreeNode::File { index, depth } => {
                self.scm_file_row(repo, group, entries[*index], Some(*depth), cx)
            }
            TreeNode::Dir {
                key,
                label,
                depth,
                files,
                children,
            } => {
                let folded = !filtering && self.scm.folded_dirs.contains(&(group, key.clone()));
                if filtering {
                    let mut col = v_flex().gap(px(1.)).child(self.scm_dir_row(
                        group,
                        key.clone(),
                        label.clone(),
                        *depth,
                        *files,
                        false,
                        false,
                        1.0,
                        cx,
                    ));
                    for child in children {
                        col = col.child(self.scm_render_tree_node(
                            repo, group, entries, child, filtering, row_h, window, cx,
                        ));
                    }
                    return col.into_any_element();
                }
                let child_rows = visible_node_rows(children, &|k| {
                    self.scm.folded_dirs.contains(&(group, k.to_string()))
                });
                let disclosure_id = SharedString::from(format!(
                    "scm-dir-disclosure-{:?}-{}-{group:?}-{key}",
                    repo.host,
                    repo.root.display()
                ));
                let dir_state = crate::ui::tree_disclosure::sample(
                    disclosure_id,
                    !folded,
                    child_rows,
                    window,
                    cx,
                );
                let row_el = self.scm_dir_row(
                    group,
                    key.clone(),
                    label.clone(),
                    *depth,
                    *files,
                    folded,
                    true,
                    dir_state.progress,
                    cx,
                );
                if !dir_state.show_children {
                    return row_el;
                }
                let mut sub = v_flex().gap(px(1.));
                for child in children {
                    sub = sub.child(self.scm_render_tree_node(
                        repo, group, entries, child, filtering, row_h, window, cx,
                    ));
                }
                let natural_h = child_rows as f32 * row_h + child_rows.saturating_sub(1) as f32;
                let subtree_id = SharedString::from(format!("scm-dir-subtree-{group:?}-{key}"));
                let wrapped = crate::ui::tree_disclosure::wrap_children(
                    subtree_id, dir_state, natural_h, sub,
                );
                v_flex()
                    .gap(px(1.))
                    .child(row_el)
                    .child(wrapped)
                    .into_any_element()
            }
        }
    }

    /// A directory in the tree view: a chevron in the status letters'
    /// column, the (possibly compacted) name, and how many changed files
    /// are under it.
    #[allow(clippy::too_many_arguments)]
    fn scm_dir_row(
        &self,
        group: ScmGroup,
        key: String,
        label: String,
        depth: usize,
        files: usize,
        collapsed: bool,
        foldable: bool,
        chevron_progress: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let id = SharedString::from(format!("scm-dir-{group:?}-{key}"));
        let selector = id.clone();
        let toggle = cx.listener({
            let key = key.clone();
            move |this, _, _window, cx| {
                this.scm.toggle_dir(group, key.clone());
                cx.notify();
            }
        });
        h_flex()
            .id(id)
            .role(gpui_kit::Role::TreeItem)
            .aria_label(SharedString::from(label.clone()))
            .aria_expanded(!collapsed)
            .debug_selector(move || selector.to_string())
            .items_center()
            .gap(px(8.))
            .min_h(rems(ROW_H / 16.))
            .w_full()
            .min_w_0()
            .px(px(ROW_INSET))
            .pl(px(ROW_INSET + depth as f32 * TREE_INDENT))
            .rounded(px(6.))
            .when(foldable, |row| {
                row.cursor_pointer()
                    .hover(|s| s.bg(gpui_kit::rgb(sf.hover)))
                    .on_click(toggle)
            })
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(key.clone()).build(window, cx)
            })
            .child(
                div()
                    .flex_none()
                    .w(px(BADGE_W))
                    .flex()
                    .justify_center()
                    .child(crate::ui::tree_disclosure::chevron(
                        chevron_progress,
                        px(12.),
                        muted,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(crate::ui::right_panel::TEXT))
                    .text_color(gpui_kit::rgb(sf.text_resting))
                    .child(label),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(rems(META_MONO))
                    .font_family(mono)
                    .text_color(muted)
                    .child(files.to_string()),
            )
            .into_any_element()
    }

    /// "…and 40 more", and the note about a status git had to truncate.
    ///
    /// Secondary: it is prose about the list rather than a row of it, and the
    /// one thing it must not do is read as another file.
    fn scm_note(&self, text: String, cx: &mut Context<Self>) -> AnyElement {
        div()
            .px(px(ROW_INSET))
            .py(px(3.))
            .text_size(rems(META))
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .into_any_element()
    }

    fn scm_group_header(
        &self,
        repo: &RepoKey,
        group: ScmGroup,
        entries: &[&StatusEntry],
        collapsed: bool,
        chevron_progress: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = entries.len();
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let id = SharedString::from(format!("scm-group-{group:?}"));
        let actions = self.scm_group_actions(&id, repo, group, entries, sf.hover, cx);
        h_flex()
            .id(id.clone())
            .role(gpui_kit::Role::Button)
            .aria_label(SharedString::from(format!(
                "{} {count}",
                t(group_label(group))
            )))
            .aria_expanded(!collapsed)
            .group(id)
            .relative()
            .items_center()
            .gap(px(6.))
            .min_h(rems(GROUP_HEADER_H / 16.))
            .px(px(ROW_INSET))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(gpui_kit::rgb(sf.hover)))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.scm_toggle_group(group, count, cx);
            }))
            // The chevron starts on the text column like the status letters
            // below it, in a box 2px narrower than their cell, so each arrow
            // stands over the `M`s and `U`s with its centre a pixel short of
            // theirs.
            .child(
                div()
                    .flex_none()
                    .w(px(GROUP_CHEVRON))
                    .flex()
                    .justify_center()
                    .child(crate::ui::tree_disclosure::chevron(
                        chevron_progress,
                        px(GROUP_CHEVRON),
                        cx.theme().muted_foreground,
                    )),
            )
            // Sentence case, medium, muted: a band label over the rows rather
            // than a heading competing with them.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(GROUP_HEADING))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(cx.theme().muted_foreground)
                    .child(t(group_label(group))),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(rems(GROUP_HEADING))
                    .text_color(cx.theme().muted_foreground)
                    .child(count.to_string()),
            )
            .child(actions)
            .into_any_element()
    }

    /// One changed file. `depth` is its level in the tree view, and `None` in
    /// the flat list — where the row carries its directory beside the name,
    /// since there is no directory row above it to say it.
    fn scm_file_row(
        &self,
        repo: &RepoKey,
        group: ScmGroup,
        entry: &StatusEntry,
        depth: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let mono = cx.theme().mono_font_family.clone();
        let path = entry.path.as_str().to_string();
        let (name, dir) = split_display_path(&path);
        let (letter, deco) = row_status(entry, group);
        let source = group_diff_source(group);
        let selected =
            self.diff_overlay_focus(repo.host, &repo.root, &source) == Some(path.as_str());
        let id = SharedString::from(format!("scm-row-{group:?}-{path}"));
        let actions = self.scm_row_actions(
            &id,
            repo,
            group,
            entry,
            if selected { sf.selected } else { sf.hover },
            cx,
        );

        let selector = id.clone();
        h_flex()
            .id(id.clone())
            // The whole path and which list it is on: the letter drawn beside
            // it is a glyph, and the directory may be elided or not drawn.
            .role(gpui_kit::Role::TreeItem)
            .aria_label(SharedString::from(format!(
                "{path}, {}",
                t(group_label(group))
            )))
            .aria_selected(selected)
            .debug_selector(move || selector.to_string())
            .group(id)
            .relative()
            .items_center()
            .gap(px(8.))
            .min_h(rems(ROW_H / 16.))
            .w_full()
            .min_w_0()
            .px(px(ROW_INSET))
            .when_some(depth, |row, depth| {
                row.pl(px(ROW_INSET + depth as f32 * TREE_INDENT))
            })
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(gpui_kit::rgb(sf.hover)))
            .when(selected, |s| s.bg(gpui_kit::rgb(sf.selected)))
            .on_click({
                let repo = repo.clone();
                let path = path.clone();
                cx.listener(move |this, _, window, cx| {
                    this.open_diff_overlay(
                        repo.host,
                        repo.root.clone(),
                        source.clone(),
                        Some(path.clone()),
                        window,
                        cx,
                    );
                })
            })
            .tooltip({
                let full_path = path.clone();
                move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full_path.clone()).build(window, cx)
                }
            })
            .context_menu({
                let app = cx.entity().downgrade();
                let repo = repo.clone();
                let entry = entry.clone();
                move |menu, _window, cx| {
                    Self::scm_row_context_menu(menu, &app, &repo, group, &entry, cx)
                }
            })
            .child(git_badge(letter, status_color(deco, cx), &mono))
            // Names use the same resting/selected hierarchy as sidebar rows.
            // The name takes its own width first and only then shrinks, down
            // to a floor; the directory beside it gets whatever is left.
            .child(
                div()
                    .flex_shrink(1.)
                    .min_w(px(NAME_FLOOR))
                    .truncate()
                    .text_size(rems(crate::ui::right_panel::TEXT))
                    .text_color(if deco == DecoStatus::Conflict {
                        status_color(deco, cx)
                    } else if selected {
                        gpui_kit::rgb(sf.text_selected).into()
                    } else {
                        gpui_kit::rgb(sf.text_resting).into()
                    })
                    .when(selected, |s| s.font_weight(gpui_kit::FontWeight::MEDIUM))
                    .when(deco == DecoStatus::Deleted, |s| s.line_through())
                    .child(name.to_string()),
            )
            // The directory is flush right and gives way from its *start*:
            // the folder nearest the file is the part that says where it is,
            // and `src/ui/…` cut from the end keeps the part that says least.
            // The row tooltip has the whole path either way. A tree row has
            // its directory above it, so it carries none.
            .when(depth.is_none(), |this| {
                this.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start()
                        .text_right()
                        .text_size(rems(META))
                        .text_color(cx.theme().muted_foreground)
                        .child(dir.to_string()),
                )
            })
            .child(actions)
            .into_any_element()
    }

    /// The buttons that appear over a hovered row.
    fn scm_row_actions(
        &self,
        row: &SharedString,
        repo: &RepoKey,
        group: ScmGroup,
        entry: &StatusEntry,
        backing: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A path git cannot be given is a path nothing can be done to. The
        // row stays readable and the buttons say why they are dead.
        let writable = entry.path.pathspec().is_some();
        let path = entry.path.as_str();
        let mut actions = action_strip(row, backing);

        for &(verb, ref icon) in row_verbs(group) {
            let id = SharedString::from(format!("scm-{verb:?}-{group:?}-{path}"));
            let repo = repo.clone();
            let entry = entry.clone();
            actions = actions.child(
                self.scm_tile(id, icon.clone(), verb_tooltip(verb), writable, cx)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.scm_row_verb(verb, &repo, group, &entry, window, cx);
                    })),
            );
        }
        actions.into_any_element()
    }

    fn scm_group_actions(
        &self,
        row: &SharedString,
        repo: &RepoKey,
        group: ScmGroup,
        entries: &[&StatusEntry],
        backing: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let paths = writable_paths(entries);
        let mut actions = action_strip(row, backing);

        for &(verb, ref icon) in group_verbs(group) {
            let id = SharedString::from(format!("scm-all-{verb:?}-{group:?}"));
            let repo = repo.clone();
            let paths = paths.clone();
            actions = actions.child(
                self.scm_tile(
                    id,
                    icon.clone(),
                    verb_all_tooltip(verb),
                    !paths.is_empty(),
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let Some(op) = verb_op(verb, group, paths.clone()) else {
                        return;
                    };
                    this.scm_op(repo.clone(), op, window, cx);
                })),
            );
        }
        actions.into_any_element()
    }

    /// A [`TILE_SIZE_XS`] tile. Smaller than `TILE_SIZE_SM`, because three of
    /// those on a row would eat 72 of the 236px a file name has to live in.
    fn scm_tile(
        &self,
        id: SharedString,
        icon: IconName,
        tooltip: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        crate::ui::window_chrome::chrome_tile_sized(
            Button::new(id).icon(Icon::new(icon.clone())),
            TILE_SIZE_XS,
            TILE_GLYPH_XS,
            false,
            cx,
        )
        .rounded(px(4.))
        .disabled(!enabled)
        .tooltip(if enabled {
            tooltip
        } else {
            t(L10nKey::ScmUnrepresentablePath)
        })
    }

    fn scm_row_verb(
        &mut self,
        verb: RowVerb,
        repo: &RepoKey,
        group: ScmGroup,
        entry: &StatusEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if verb == RowVerb::OpenConflict {
            self.open_diff_overlay(
                repo.host,
                repo.root.clone(),
                group_diff_source(group),
                Some(entry.path.as_str().to_string()),
                window,
                cx,
            );
            return;
        }
        let Some(op) = verb_op(verb, group, vec![entry.path.clone()]) else {
            return;
        };
        self.scm_op(repo.clone(), op, window, cx);
    }

    fn scm_row_context_menu(
        menu: PopupMenu,
        app: &gpui_kit::WeakEntity<Self>,
        repo: &RepoKey,
        group: ScmGroup,
        entry: &StatusEntry,
        cx: &gpui_kit::App,
    ) -> PopupMenu {
        let rel = entry.path.as_str().to_string();
        let host = repo.host;
        let absolute = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host)
            .map(|h| h.join(&repo.root, &rel))
            .unwrap_or_else(|| repo.root.join(&rel));
        let source = group_diff_source(group);
        let staged = group == ScmGroup::Staged;

        let mut menu = menu.min_w(px(200.)).item(
            PopupMenuItem::new(t(L10nKey::FileTreeContextOpen)).on_click({
                let app = app.clone();
                let absolute = absolute.clone();
                move |_, window, cx| {
                    let _ = app.update(cx, |this, cx| {
                        this.open_file_in_editor(&absolute, window, cx)
                    });
                }
            }),
        );
        if lyrel_core::core::web::is_html_preview_path(&absolute) {
            menu = menu
                .item(
                    PopupMenuItem::new(t(L10nKey::PanelOpenInBrowser)).on_click({
                        let app = app.clone();
                        let absolute = absolute.clone();
                        move |_, _window, cx| {
                            let _ = app.update(cx, |this, cx| {
                                this.open_html_preview(host, &absolute, cx);
                            });
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(t(L10nKey::BrowserOpenExternal)).on_click({
                        let app = app.clone();
                        let absolute = absolute.clone();
                        move |_, _window, cx| {
                            let _ = app.update(cx, |this, cx| {
                                this.open_html_in_system_browser(host, &absolute, cx);
                            });
                        }
                    }),
                );
        }
        let mut menu = menu
            .item(PopupMenuItem::new(t(L10nKey::ScmOpenChanges)).on_click({
                let app = app.clone();
                let repo = repo.clone();
                let rel = rel.clone();
                move |_, window, cx| {
                    let _ = app.update(cx, |this, cx| {
                        this.open_diff_overlay(
                            repo.host,
                            repo.root.clone(),
                            source.clone(),
                            Some(rel.clone()),
                            window,
                            cx,
                        );
                    });
                }
            }))
            .separator()
            .item(
                PopupMenuItem::new(if staged {
                    t(L10nKey::ScmUnstage)
                } else {
                    t(L10nKey::ScmStage)
                })
                .on_click({
                    let app = app.clone();
                    let repo = repo.clone();
                    let paths = vec![entry.path.clone()];
                    move |_, window, cx| {
                        let op = if staged {
                            GitOp::Unstage {
                                paths: paths.clone(),
                            }
                        } else {
                            GitOp::Stage {
                                paths: paths.clone(),
                            }
                        };
                        let _ =
                            app.update(cx, |this, cx| this.scm_op(repo.clone(), op, window, cx));
                    }
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextCopyPath)).on_click({
                    // Same locality rule as Reveal below: a remote
                    // repository's paths belong to its own filesystem and
                    // are left spelled the way that machine spells them.
                    let text = match repo.host == HostId::LOCAL {
                        true => lyrel_ui_base::path_display::native_separators(&absolute)
                            .display()
                            .to_string(),
                        false => absolute.display().to_string(),
                    };
                    move |_, _window, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
                    }
                }),
            );

        // Revealing a path only means anything on the machine the window is
        // running on; on a remote repository, offer streaming Download instead.
        if repo.host == HostId::LOCAL {
            menu = menu.item(
                PopupMenuItem::new(crate::ui::right_panel::reveal_label()).on_click({
                    let absolute = absolute.clone();
                    move |_, _window, cx| {
                        cx.reveal_path(&lyrel_ui_base::path_display::native_separators(&absolute))
                    }
                }),
            );
        } else {
            menu = menu.item(PopupMenuItem::new(t(L10nKey::Download)).on_click({
                let app = app.clone();
                let host = repo.host;
                let absolute = absolute.clone();
                move |_, window, cx| {
                    let _ = app.update(cx, |this, cx| {
                        this.download_remote_path(host, absolute.clone(), window, cx);
                    });
                }
            }));
        }

        if let Some(op) = verb_op(RowVerb::Discard, group, vec![entry.path.clone()]) {
            menu = menu.separator().item(
                PopupMenuItem::new(t(L10nKey::ScmDiscard))
                    .danger()
                    .on_click({
                        let app = app.clone();
                        let repo = repo.clone();
                        move |_, window, cx| {
                            let op = op.clone();
                            let _ = app
                                .update(cx, |this, cx| this.scm_op(repo.clone(), op, window, cx));
                        }
                    }),
            );
        }
        menu
    }

    /// What `app.rs`'s `GitStatusCache` observer calls when the cheap
    /// per-tab probe lands.
    ///
    /// That probe runs at every command boundary, which makes it the best
    /// signal there is that the working tree moved — far better than a timer.
    /// The comparison in front of the bump is what keeps it from turning every
    /// notification (including the one the probe's *start* fires) into another
    /// `git status`.
    pub(crate) fn right_panel_refresh_changes(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.pane_repo().cloned() else {
            return;
        };
        let Some(seen) = cx
            .try_global::<crate::ui::scm::status_cache::GitStatusCache>()
            .and_then(|cache| cache.status_for(repo.host, &repo.root))
        else {
            return;
        };
        if self.scm.last_tab_status.as_ref() == Some(&seen) {
            return;
        }
        self.scm.last_tab_status = Some(seen);
        self.scm_invalidate(repo.host, &repo.root, cx);
        cx.notify();
    }

    fn scm_toggle_group(&mut self, group: ScmGroup, count: usize, cx: &mut Context<Self>) {
        let collapsed = self.scm.group_collapsed(group, count);
        self.scm.set_group_collapsed(group, !collapsed);
        cx.notify();
    }
}

/// Which sections an entry shows up in.
///
/// A file can be staged and unstaged at once (`XY == "MM"`), and then it
/// belongs in both — the same thing VS Code shows, and the honest reading of
/// what a commit right now would contain.
pub(crate) fn in_group(entry: &StatusEntry, group: ScmGroup) -> bool {
    match group {
        ScmGroup::Merge => entry.is_conflicted(),
        ScmGroup::Untracked => entry.is_untracked(),
        ScmGroup::Staged => entry.is_staged(),
        ScmGroup::Changes => entry.is_unstaged() && !entry.is_untracked(),
    }
}

/// The letter and colour a row wears, decided by the half of `XY` its group
/// is about — a file staged as added and then modified is `A` under Staged
/// and `M` under Changes, which is what `git status` itself says.
pub(crate) fn row_status(entry: &StatusEntry, group: ScmGroup) -> (&'static str, DecoStatus) {
    let deco = match group {
        ScmGroup::Merge => DecoStatus::Conflict,
        ScmGroup::Untracked => DecoStatus::Untracked,
        ScmGroup::Staged => code_deco(entry.index),
        ScmGroup::Changes => code_deco(entry.worktree),
    };
    let letter = match group {
        // The two groups whose letter is fixed use the shared glyph table, so
        // a conflict is `U` here and in the file tree alike.
        ScmGroup::Merge | ScmGroup::Untracked => status_glyph(deco),
        ScmGroup::Staged => letter_of(entry.index),
        ScmGroup::Changes => letter_of(entry.worktree),
    };
    (letter, deco)
}

/// `ChangeCode::letter` returns a `char`; rows want a `&'static str` so the
/// badge never allocates. `T` and `C` keep their own letters rather than being
/// folded into `M` and `R` — git shows them, and they mean different things.
fn letter_of(code: ChangeCode) -> &'static str {
    match code {
        ChangeCode::None => " ",
        ChangeCode::Modified => "M",
        ChangeCode::TypeChanged => "T",
        ChangeCode::Added => "A",
        ChangeCode::Deleted => "D",
        ChangeCode::Renamed => "R",
        ChangeCode::Copied => "C",
        ChangeCode::Unmerged => "U",
    }
}

fn code_deco(code: ChangeCode) -> DecoStatus {
    match code {
        ChangeCode::Deleted => DecoStatus::Deleted,
        ChangeCode::Added => DecoStatus::Added,
        ChangeCode::Renamed | ChangeCode::Copied => DecoStatus::Renamed,
        ChangeCode::Unmerged => DecoStatus::Conflict,
        _ => DecoStatus::Modified,
    }
}

/// Which patch a row's click opens.
///
/// Staged rows show `git diff --cached`; everything else shows the working
/// tree. Getting this wrong is not cosmetic — the file name would be right and
/// the hunks underneath it would be someone else's.
pub(crate) fn group_diff_source(group: ScmGroup) -> DiffSource {
    match group {
        ScmGroup::Staged => DiffSource::Staged,
        ScmGroup::Merge | ScmGroup::Changes | ScmGroup::Untracked => DiffSource::Worktree,
    }
}

fn group_label(group: ScmGroup) -> L10nKey {
    match group {
        ScmGroup::Merge => L10nKey::ScmGroupMerge,
        ScmGroup::Staged => L10nKey::ScmGroupStaged,
        ScmGroup::Changes => L10nKey::ScmGroupChanges,
        ScmGroup::Untracked => L10nKey::ScmGroupUntracked,
    }
}

/// Whether a group nobody has touched starts folded.
pub(crate) fn starts_collapsed(group: ScmGroup, count: usize) -> bool {
    group == ScmGroup::Untracked && count > UNTRACKED_AUTO_COLLAPSE
}

/// What the branch row says where the branch name goes.
pub(crate) fn head_label(head: &HeadState) -> String {
    match head {
        // A detached HEAD has no name, so it wears its sha — shortened to the
        // seven characters git itself abbreviates to.
        HeadState::Detached { oid } => oid.chars().take(7).collect(),
        _ => head.label(),
    }
}

/// The `↑2 ↓0` reading, or nothing.
///
/// A branch that is level with its upstream says nothing at all: the quiet
/// state is the common one, and a token that is always there stops being read.
/// A branch with no upstream offers to publish instead — but only if there is
/// a branch to publish. A detached or unborn HEAD has no upstream *by
/// definition*, and the offer there is one the sync tile already refuses
/// (#545); it was the widest token on the row while naming the one thing that
/// could not happen.
///
/// Once there *is* something to say, both halves are said, zero included. The
/// pair is one reading of one distance, and dropping the empty half makes it
/// change shape as the numbers move — `↑2` becoming `↑2 ↓1` on a fetch is a
/// different-looking thing in the corner of the eye, where `↑2 ↓0` becoming
/// `↑2 ↓1` is the same thing with a digit changed.
pub(crate) fn tracking_chip(
    upstream: Option<&str>,
    ahead_behind: Option<(u32, u32)>,
    pushable: bool,
) -> Option<String> {
    if upstream.is_none() {
        return pushable.then(|| t(L10nKey::ScmPublishBranch).to_string());
    }
    match ahead_behind? {
        (0, 0) => None,
        (ahead, behind) => Some(format!("↑{ahead} ↓{behind}")),
    }
}

/// A quiet token on the branch row: the tracking distance, or the count of
/// other repositories.
///
/// Not `info_chip`. A chip's fill is what earns it the right to shout, and the
/// only two things on this row worth shouting are a state you could forget you
/// are in — detached, mid-rebase, armed to amend — and they already wear the
/// warning tint. `↑2 ↓0` is a reading, so it reads as text; the row's own 6px
/// gap is enough to keep it off the branch name without a box around it.
///
/// The same quiet mono step the panel's badges and chips are set on, minus the
/// fill, so a note and a chip still line up as one row of tokens.
/// The fill under the commit area's two shapes — the message box and the split
/// button's frame.
///
/// Half of the ramp's first rung, not the rung itself. `hover` is what a row
/// wears while the pointer is on it, which is a state that lasts a moment;
/// these two wear their fill permanently, and at full strength they were the
/// loudest thing on an idle panel. Both read from here so they cannot drift
/// apart: the commit area is one block, and two greys a shade off each other
/// look like a mistake rather than a hierarchy.
fn field_fill(sf: lyrel_ui_base::presets::Surface) -> u32 {
    lyrel_ui_base::presets::mix(sf.base, sf.hover, 0.5)
}

/// One half of the split commit control: paints nothing, ever.
///
/// Every state is transparent so the frame around both halves is the only
/// thing that fills, and the control lights as one shape rather than one end.
/// Two of those states are worth naming, because a stock variant gets them
/// wrong here in opposite directions:
///
/// * `.ghost()` hovers to `sidebar_accent`, which sits close enough to the
///   frame's own fill that the half would light almost invisibly — the worst of
///   both, a highlight you can see is uneven but cannot read.
/// * gpui-component resolves a `Custom` variant's *selected* paint from its
///   `active` slot, and a dropdown marks its trigger selected for as long as
///   the menu is open. Anything but transparent there parks a block on the
///   chevron for the whole time the user is reading the menu.
fn commit_half(ink: gpui_kit::Hsla, cx: &gpui_kit::App) -> ButtonCustomVariant {
    let clear = gpui_kit::transparent_black();
    ButtonCustomVariant::new(cx)
        .color(clear)
        .foreground(ink)
        .hover(clear)
        .active(clear)
}

/// How the split commit control is painted.
#[derive(Clone, Copy)]
struct CommitPaint {
    fill: gpui_kit::Hsla,
    hover: gpui_kit::Hsla,
    ink: gpui_kit::Hsla,
    seam: gpui_kit::Hsla,
}

/// Committable: an inverted neutral — the panel's ink as the fill and its own
/// surface as the label, so it is the one solid shape in a panel of rows, and
/// it stays neutral rather than borrowing the accent the sidebar and focus
/// rings already spend. Not committable: the message box's faint fill and the
/// panel's ink, a control that is there but is not asking for anything.
///
/// The label ink is the opaque surface rather than `theme.background`, which
/// carries the window's transparency when one is configured.
fn commit_paint(live: bool, cx: &gpui_kit::App) -> CommitPaint {
    let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
    let fg = cx.theme().foreground;
    match live {
        true => {
            let ink: gpui_kit::Hsla = gpui_kit::rgb(sf.base).into();
            CommitPaint {
                fill: fg,
                hover: fg.blend(ink.opacity(0.14)),
                ink,
                seam: ink.opacity(0.24),
            }
        }
        false => CommitPaint {
            fill: gpui_kit::rgb(field_fill(sf)).into(),
            hover: gpui_kit::rgb(sf.hover).into(),
            ink: fg,
            seam: fg.opacity(0.18),
        },
    }
}

fn branch_note(text: &str, ink: gpui_kit::Hsla, mono: &SharedString) -> AnyElement {
    div()
        .flex_none()
        .text_size(rems(META_MONO))
        .font_family(mono.clone())
        .text_color(ink)
        .child(text.to_string())
        .into_any_element()
}

/// Which sequencer operation is parked in the repository.
///
/// `RebaseInteractive` reads as "rebasing" on purpose: modern git writes
/// `rebase-merge/interactive` for every rebase, so the distinction the variant
/// name suggests is not one the repository on disk can actually make — and
/// `git status` does not draw it either.
pub(crate) fn operation_label(op: RepoOperation) -> L10nKey {
    match op {
        RepoOperation::Merge => L10nKey::ScmOpMerge,
        RepoOperation::Rebase | RepoOperation::RebaseInteractive => L10nKey::ScmOpRebase,
        RepoOperation::CherryPick => L10nKey::ScmOpCherryPick,
        RepoOperation::Revert => L10nKey::ScmOpRevert,
        RepoOperation::Bisect => L10nKey::ScmOpBisect,
        RepoOperation::Am => L10nKey::ScmOpAm,
    }
}

/// What the commit button says, and whether it can be pressed at all.
pub(crate) struct CommitPlan {
    pub(crate) label: L10nKey,
    pub(crate) enabled: bool,
    /// Why the button is disabled, when it is. "Nothing to commit" and "write
    /// a message" call for opposite actions, and one tooltip for both sends
    /// the user staging files they already staged.
    pub(crate) reason: L10nKey,
}

/// Decide both from the state of the index.
///
/// "Commit All" rather than a silent `-a`: with nothing staged, `git commit`
/// would commit nothing, and the honest thing is to say on the button that
/// every tracked change is about to go in. An armed amend needs no message —
/// `--no-edit` keeps the one that is already on HEAD.
pub(crate) fn commit_plan(status: &WorkingTreeStatus, amend: bool, message: &str) -> CommitPlan {
    let staged = status.staged().next().is_some();
    let tracked_edits = status.unstaged().next().is_some();
    let label = if amend {
        L10nKey::ScmCommitAmendButton
    } else if staged {
        L10nKey::ScmCommitButton
    } else {
        L10nKey::ScmCommitAllButton
    };
    let has_message = !message.trim().is_empty();
    // Mid-merge, an empty message is still committable: `ops` sends
    // `--allow-empty-message` for exactly this, because refusing would strand
    // the merge behind a message the user deliberately cleared.
    let merging = matches!(status.operation, Some(RepoOperation::Merge));
    let something = staged || tracked_edits || amend;
    CommitPlan {
        label,
        enabled: something && (has_message || amend || merging),
        reason: if something {
            L10nKey::ScmCommitNeedsMessage
        } else {
            L10nKey::ScmNothingToCommit
        },
    }
}

/// Whether a commit has to stage everything tracked first (`-a`).
pub(crate) fn commit_stages_everything(status: &WorkingTreeStatus, amend: bool) -> bool {
    // Amending with nothing staged means "fix the message", not "sweep the
    // working tree into the commit I already made".
    !amend && status.staged().next().is_none()
}

/// The branch a push would move, or why there is no push to make.
///
/// Both dead ends used to die in the same silent `let-else` in `scm_push`
/// (#545): a detached HEAD has no branch to push — and pushing a bare sha
/// needs a refspec the panel has no way to ask for — while an unborn branch
/// has a name but no commits to send yet. The key binding, the palette and
/// the follow-up half of "Commit and Push" all land in that guard, so the
/// reason is a key the caller can toast, not a log line.
pub(crate) fn pushable_branch(head: &HeadState) -> Result<&str, L10nKey> {
    match head {
        HeadState::Branch { name, .. } => Ok(name),
        HeadState::Detached { .. } => Err(L10nKey::ScmPushDetached),
        HeadState::Unborn { .. } => Err(L10nKey::ScmPushNoCommits),
    }
}

/// What a row's buttons do. Named rather than inlined because the same verb
/// appears on the row, on its group header and in its context menu, and the
/// three must not drift into meaning different things.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RowVerb {
    Discard,
    Stage,
    Unstage,
    OpenConflict,
    MarkResolved,
}

/// Right to left, most-used last: the pointer travels to the right edge, so
/// the button under it should be the one nine hovers out of ten want.
pub(crate) fn row_verbs(group: ScmGroup) -> &'static [(RowVerb, IconName)] {
    match group {
        ScmGroup::Merge => &[
            (RowVerb::OpenConflict, IconName::Eye),
            (RowVerb::MarkResolved, IconName::Check),
        ],
        ScmGroup::Staged => &[(RowVerb::Unstage, IconName::Minus)],
        ScmGroup::Changes | ScmGroup::Untracked => &[
            (RowVerb::Discard, IconName::Undo2),
            (RowVerb::Stage, IconName::Plus),
        ],
    }
}

/// The header's buttons are the row's, minus the ones that only make sense
/// for one file: there is no group-wide "open the conflict".
pub(crate) fn group_verbs(group: ScmGroup) -> &'static [(RowVerb, IconName)] {
    match group {
        ScmGroup::Merge => &[(RowVerb::MarkResolved, IconName::Check)],
        _ => row_verbs(group),
    }
}

/// The operation a verb runs over one or many paths. `None` for the verbs
/// that change no state.
pub(crate) fn verb_op(verb: RowVerb, group: ScmGroup, paths: Vec<RepoPath>) -> Option<GitOp> {
    if paths.is_empty() {
        return None;
    }
    Some(match verb {
        // Resolving a conflict is `git add`, exactly as it is on the command
        // line — there is no separate "resolve" verb in git.
        RowVerb::Stage | RowVerb::MarkResolved => GitOp::Stage { paths },
        RowVerb::Unstage => GitOp::Unstage { paths },
        RowVerb::Discard if group == ScmGroup::Untracked => {
            let directories = paths.iter().any(|p| p.as_str().ends_with('/'));
            GitOp::DiscardUntracked { paths, directories }
        }
        RowVerb::Discard => GitOp::DiscardWorktree { paths },
        RowVerb::OpenConflict => return None,
    })
}

/// The paths in a group git can actually be told about.
///
/// A path that is not valid UTF-8 cannot be sent as a pathspec at all, and
/// `GitOp::validate` rejects the whole operation over one of them — so a group
/// action has to leave them out rather than fail for everyone. Their own rows
/// are greyed out and say why.
pub(crate) fn writable_paths(entries: &[&StatusEntry]) -> Vec<RepoPath> {
    entries
        .iter()
        .filter(|e| e.path.pathspec().is_some())
        .map(|e| e.path.clone())
        .collect()
}

fn verb_tooltip(verb: RowVerb) -> &'static str {
    t(match verb {
        RowVerb::Discard => L10nKey::ScmDiscard,
        RowVerb::Stage => L10nKey::ScmStage,
        RowVerb::Unstage => L10nKey::ScmUnstage,
        RowVerb::OpenConflict => L10nKey::ScmOpenConflict,
        RowVerb::MarkResolved => L10nKey::ScmMarkResolved,
    })
}

fn verb_all_tooltip(verb: RowVerb) -> &'static str {
    t(match verb {
        RowVerb::Discard => L10nKey::ScmDiscardAll,
        RowVerb::Stage => L10nKey::ScmStageAll,
        RowVerb::Unstage => L10nKey::ScmUnstageAll,
        RowVerb::OpenConflict => L10nKey::ScmOpenConflict,
        RowVerb::MarkResolved => L10nKey::ScmMarkResolved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::test_window::harness;
    use gpui_kit::TestAppContext;
    use lyrel_core::core::config::{DiffViewMode, RightPanelTab};
    use lyrel_core::core::git::status::{ConflictKind, EntryKind, RepoPath};
    use lyrel_ui_base::actions::{ScmCommit, ToggleFullscreen};
    use lyrel_ui_base::config::CoreConfig;

    fn entry(path: &str, index: ChangeCode, worktree: ChangeCode, kind: EntryKind) -> StatusEntry {
        StatusEntry {
            path: RepoPath::from_bytes(path.as_bytes()),
            orig_path: None,
            index,
            worktree,
            kind,
            submodule: None,
            rename_score: None,
            conflict: (kind == EntryKind::Unmerged).then_some(ConflictKind::BothModified),
        }
    }

    fn groups_of(entry: &StatusEntry) -> Vec<ScmGroup> {
        ScmGroup::ORDER
            .into_iter()
            .filter(|g| in_group(entry, *g))
            .collect()
    }

    #[test]
    fn a_file_staged_and_edited_again_lands_in_both_groups() {
        let e = entry(
            "a.rs",
            ChangeCode::Modified,
            ChangeCode::Modified,
            EntryKind::Tracked,
        );
        assert_eq!(groups_of(&e), vec![ScmGroup::Staged, ScmGroup::Changes]);
    }

    #[test]
    fn each_other_kind_of_entry_lands_in_exactly_one_group() {
        let staged = entry(
            "a.rs",
            ChangeCode::Added,
            ChangeCode::None,
            EntryKind::Tracked,
        );
        assert_eq!(groups_of(&staged), vec![ScmGroup::Staged]);

        let unstaged = entry(
            "b.rs",
            ChangeCode::None,
            ChangeCode::Modified,
            EntryKind::Tracked,
        );
        assert_eq!(groups_of(&unstaged), vec![ScmGroup::Changes]);

        let untracked = entry(
            "c.rs",
            ChangeCode::None,
            ChangeCode::None,
            EntryKind::Untracked,
        );
        assert_eq!(groups_of(&untracked), vec![ScmGroup::Untracked]);

        // A conflict is only ever a conflict: it must not also show up under
        // Changes, or resolving it would look like two separate jobs.
        let conflict = entry(
            "d.rs",
            ChangeCode::Unmerged,
            ChangeCode::Unmerged,
            EntryKind::Unmerged,
        );
        assert_eq!(groups_of(&conflict), vec![ScmGroup::Merge]);
    }

    #[test]
    fn a_row_wears_the_letter_of_the_half_its_group_is_about() {
        // Added to the index, then edited again in the working tree.
        let e = entry(
            "a.rs",
            ChangeCode::Added,
            ChangeCode::Modified,
            EntryKind::Tracked,
        );
        assert_eq!(row_status(&e, ScmGroup::Staged), ("A", DecoStatus::Added));
        assert_eq!(
            row_status(&e, ScmGroup::Changes),
            ("M", DecoStatus::Modified)
        );

        let untracked = entry(
            "c.rs",
            ChangeCode::None,
            ChangeCode::None,
            EntryKind::Untracked,
        );
        assert_eq!(
            row_status(&untracked, ScmGroup::Untracked),
            ("?", DecoStatus::Untracked)
        );
        let conflict = entry(
            "d.rs",
            ChangeCode::Unmerged,
            ChangeCode::Unmerged,
            EntryKind::Unmerged,
        );
        assert_eq!(
            row_status(&conflict, ScmGroup::Merge),
            ("U", DecoStatus::Conflict)
        );
    }

    #[test]
    fn staged_rows_open_the_cached_diff_and_the_rest_the_working_tree() {
        assert_eq!(group_diff_source(ScmGroup::Staged), DiffSource::Staged);
        for group in [ScmGroup::Merge, ScmGroup::Changes, ScmGroup::Untracked] {
            assert_eq!(group_diff_source(group), DiffSource::Worktree);
        }
    }

    #[test]
    fn only_a_long_untracked_list_starts_folded() {
        assert!(!starts_collapsed(
            ScmGroup::Untracked,
            UNTRACKED_AUTO_COLLAPSE
        ));
        assert!(starts_collapsed(
            ScmGroup::Untracked,
            UNTRACKED_AUTO_COLLAPSE + 1
        ));
        for group in [ScmGroup::Merge, ScmGroup::Staged, ScmGroup::Changes] {
            assert!(!starts_collapsed(group, 1_000));
        }
    }

    #[test]
    fn every_button_a_row_offers_maps_to_the_verb_it_is_named_for() {
        let file = vec![RepoPath::from_bytes(b"a.rs")];
        assert!(matches!(
            verb_op(RowVerb::Stage, ScmGroup::Changes, file.clone()),
            Some(GitOp::Stage { .. })
        ));
        assert!(matches!(
            verb_op(RowVerb::Unstage, ScmGroup::Staged, file.clone()),
            Some(GitOp::Unstage { .. })
        ));
        // Resolving a conflict is `git add`; git has no other verb for it.
        assert!(matches!(
            verb_op(RowVerb::MarkResolved, ScmGroup::Merge, file.clone()),
            Some(GitOp::Stage { .. })
        ));
        assert!(matches!(
            verb_op(RowVerb::Discard, ScmGroup::Changes, file.clone()),
            Some(GitOp::DiscardWorktree { .. })
        ));
        // `checkout --` cannot restore a file git has never heard of.
        assert!(matches!(
            verb_op(RowVerb::Discard, ScmGroup::Untracked, file.clone()),
            Some(GitOp::DiscardUntracked {
                directories: false,
                ..
            })
        ));
        assert!(matches!(
            verb_op(
                RowVerb::Discard,
                ScmGroup::Untracked,
                vec![RepoPath::from_bytes(b"vendor/")]
            ),
            Some(GitOp::DiscardUntracked {
                directories: true,
                ..
            })
        ));
        assert!(verb_op(RowVerb::OpenConflict, ScmGroup::Merge, file).is_none());
        assert!(verb_op(RowVerb::Stage, ScmGroup::Changes, Vec::new()).is_none());
    }

    #[test]
    fn everything_that_can_lose_work_says_so_before_it_runs() {
        // The gate in `scm_op` keys off `destructive()`. If one of these ever
        // stopped reporting, the panel would throw the work away in silence.
        let paths = vec![RepoPath::from_bytes(b"a.rs")];
        for group in [ScmGroup::Changes, ScmGroup::Untracked] {
            let op = verb_op(RowVerb::Discard, group, paths.clone()).expect("discard has an op");
            assert!(op.destructive().is_some(), "{group:?} discard");
        }
        // Staging and unstaging are reversible, so they must not stop to ask.
        for verb in [RowVerb::Stage, RowVerb::Unstage, RowVerb::MarkResolved] {
            let op = verb_op(verb, ScmGroup::Changes, paths.clone()).expect("verb has an op");
            assert!(op.destructive().is_none(), "{verb:?}");
        }
    }

    #[test]
    fn a_group_action_leaves_out_the_paths_git_cannot_be_told_about() {
        let good = entry(
            "a.rs",
            ChangeCode::None,
            ChangeCode::Modified,
            EntryKind::Tracked,
        );
        let mut bad = good.clone();
        bad.path = RepoPath::from_bytes(&[0xff, 0xfe, b'.', b'r', b's']);
        assert!(bad.path.pathspec().is_none(), "the fixture must be lossy");

        let paths = writable_paths(&[&good, &bad]);
        assert_eq!(paths.len(), 1, "the lossy path is dropped, not carried");
        // One unrepresentable path would otherwise fail the operation for the
        // whole group.
        let op = verb_op(RowVerb::Stage, ScmGroup::Changes, paths).expect("still has work to do");
        assert!(op.validate().is_ok());

        let all_bad = verb_op(RowVerb::Stage, ScmGroup::Changes, writable_paths(&[&bad]));
        assert!(all_bad.is_none(), "nothing to do means no operation at all");
    }

    #[test]
    fn a_group_header_offers_no_button_that_only_makes_sense_for_one_file() {
        let verbs: Vec<RowVerb> = group_verbs(ScmGroup::Merge)
            .iter()
            .map(|(v, _)| *v)
            .collect();
        assert_eq!(verbs, vec![RowVerb::MarkResolved]);
        for group in [ScmGroup::Staged, ScmGroup::Changes, ScmGroup::Untracked] {
            for (verb, _) in group_verbs(group) {
                assert_ne!(*verb, RowVerb::OpenConflict);
            }
        }
    }

    /// No type size in this panel is a number.
    ///
    /// The Source Control tab spent its whole life one step under the rest of
    /// the right panel, and every part of how that happened was quiet. It was
    /// branched from main hours before the interface font scale landed and
    /// copied the ramp as it stood; the commit that moved every other file onto
    /// rems could not touch these, because they were not on main yet; and the
    /// merge that brought the two together had nothing to conflict over,
    /// because the two sides had edited different files. Three sizes frozen at
    /// 12/11/10.5 while their neighbours went to 14/13/12/11 and started
    /// tracking `ui_font_size`, and the only thing that could have caught it
    /// was somebody looking at two tabs and noticing.
    ///
    /// So: a size the reader can *read* is `rems(TEXT)` and its four siblings,
    /// and a `text_size(px(…))` anywhere under `scm/` is either a mistake or a
    /// value that should have been one of them. `px` still belongs on the
    /// things type sits inside — row heights, tiles, the marks — and this only
    /// looks at `text_size`.
    ///
    /// Reading the source is the point. Any assertion over the constants would
    /// only prove the constants agree with themselves; what went wrong was a
    /// literal at a call site, and a literal at a call site is what this reads.
    #[test]
    fn the_panels_type_is_named_rather_than_numbered() {
        // Assembled rather than written, because this test reads the file it is
        // written in and a spelled-out needle would find itself.
        let needle = concat!("text_size", "(px(");
        for (file, src) in [
            ("panel.rs", include_str!("panel.rs")),
            ("graph.rs", include_str!("graph.rs")),
            ("detail.rs", include_str!("detail.rs")),
        ] {
            let offenders: Vec<&str> = src
                .lines()
                .map(str::trim)
                .filter(|line| !line.starts_with("//"))
                .filter(|line| line.contains(needle))
                .collect();
            assert!(
                offenders.is_empty(),
                "{file} sets type in pixels, which is how the panel fell a step \
                 behind the rest of the window last time: {offenders:?}"
            );
        }
    }

    /// The group chevron's box and the status letter's cell are one column.
    ///
    /// This is the detail that makes the list look drawn rather than
    /// assembled: every group arrow sits directly above the `M`s and `A`s of
    /// the rows it heads. The two widths live in two files — `git_badge` owns
    /// the letter's cell, this module owns the chevron's box — so nothing but
    /// this assertion stops one of them from moving on its own. Both start on
    /// the text column, so the centres agree to within a pixel as long as the
    /// chevron's box is the cell's width or up to 2px narrower.
    #[test]
    fn the_group_chevron_stands_in_the_status_letters_column() {
        assert_eq!(BADGE_W, crate::ui::right_panel::BADGE_W);
        const { assert!(GROUP_CHEVRON <= BADGE_W && BADGE_W - GROUP_CHEVRON <= 2.) };
    }

    fn repo(root: &str) -> RepoKey {
        RepoKey {
            host: HostId::LOCAL,
            root: PathBuf::from(root),
        }
    }

    fn status_of_repo(root: &str, entries: Vec<StatusEntry>) -> WorkingTreeStatus {
        WorkingTreeStatus {
            root: PathBuf::from(root),
            home: PathBuf::from(root),
            head: HeadState::Branch {
                name: "main".into(),
                oid: "1111111".into(),
            },
            upstream: None,
            ahead_behind: None,
            total_entries: entries.len(),
            entries,
            truncated: false,
            stash_count: 0,
            operation: None,
            prefilled_message: None,
        }
    }

    #[test]
    fn the_commit_button_says_what_pressing_it_would_actually_do() {
        let staged = status_of_repo(
            "/a",
            vec![entry(
                "a.rs",
                ChangeCode::Modified,
                ChangeCode::None,
                EntryKind::Tracked,
            )],
        );
        let unstaged = status_of_repo(
            "/a",
            vec![entry(
                "a.rs",
                ChangeCode::None,
                ChangeCode::Modified,
                EntryKind::Tracked,
            )],
        );
        let clean = status_of_repo("/a", Vec::new());

        assert_eq!(
            commit_plan(&staged, false, "msg").label,
            L10nKey::ScmCommitButton
        );
        // Nothing staged: the button says so rather than quietly running -a.
        assert_eq!(
            commit_plan(&unstaged, false, "msg").label,
            L10nKey::ScmCommitAllButton
        );
        assert_eq!(
            commit_plan(&staged, true, "").label,
            L10nKey::ScmCommitAmendButton
        );

        assert!(commit_plan(&staged, false, "msg").enabled);
        assert!(
            !commit_plan(&staged, false, "   ").enabled,
            "an all-whitespace message is no message"
        );
        // ...and the reason must say so: staged work with a blank message is
        // not "nothing to commit", which is what the palette path used to
        // answer (#546).
        assert_eq!(
            commit_plan(&staged, false, "  ").reason,
            L10nKey::ScmCommitNeedsMessage
        );
        assert_eq!(
            commit_plan(&clean, false, "msg").reason,
            L10nKey::ScmNothingToCommit
        );
        assert!(
            commit_plan(&clean, true, "").enabled,
            "amending with no message keeps HEAD's own with --no-edit"
        );
        assert!(!commit_plan(&clean, false, "msg").enabled);
    }

    #[test]
    fn a_head_without_a_pushable_branch_says_why() {
        let branch = HeadState::Branch {
            name: "main".into(),
            oid: "1111111".into(),
        };
        assert_eq!(pushable_branch(&branch), Ok("main"));
        // The two states the old let-else in scm_push swallowed without a
        // word (#545): the toast now names each one.
        assert_eq!(
            pushable_branch(&HeadState::Detached {
                oid: "1111111".into()
            }),
            Err(L10nKey::ScmPushDetached)
        );
        assert_eq!(
            pushable_branch(&HeadState::Unborn {
                branch: "main".into()
            }),
            Err(L10nKey::ScmPushNoCommits)
        );
    }

    #[test]
    fn only_a_commit_with_an_empty_index_sweeps_the_working_tree() {
        let staged = status_of_repo(
            "/a",
            vec![entry(
                "a.rs",
                ChangeCode::Modified,
                ChangeCode::None,
                EntryKind::Tracked,
            )],
        );
        let unstaged = status_of_repo(
            "/a",
            vec![entry(
                "a.rs",
                ChangeCode::None,
                ChangeCode::Modified,
                EntryKind::Tracked,
            )],
        );
        assert!(commit_stages_everything(&unstaged, false));
        assert!(!commit_stages_everything(&staged, false));
        // Amending is "fix the last commit", not "add everything to it".
        assert!(!commit_stages_everything(&unstaged, true));
    }

    #[test]
    fn a_branch_level_with_its_upstream_says_nothing() {
        assert_eq!(tracking_chip(Some("origin/main"), Some((0, 0)), true), None);
        // Both halves once there is anything to say, so the reading keeps its
        // shape as the numbers move.
        assert_eq!(
            tracking_chip(Some("origin/main"), Some((2, 0)), true).as_deref(),
            Some("↑2 ↓0")
        );
        assert_eq!(
            tracking_chip(Some("origin/main"), Some((0, 1)), true).as_deref(),
            Some("↑0 ↓1")
        );
        assert_eq!(
            tracking_chip(Some("origin/main"), Some((2, 1)), true).as_deref(),
            Some("↑2 ↓1")
        );
        // Nothing to compare against is not the same as being level: the chip
        // becomes the offer to publish.
        assert_eq!(
            tracking_chip(None, None, true).as_deref(),
            Some(t(L10nKey::ScmPublishBranch))
        );
        // Unless there is no branch to publish. A detached HEAD has no
        // upstream by definition, and the tile beside this token already
        // refuses the operation (#545) — offering it here only made the row
        // wider while naming the one thing that cannot happen.
        assert_eq!(tracking_chip(None, None, false), None);
        // An upstream git could not count against says nothing rather than
        // claiming zero.
        assert_eq!(tracking_chip(Some("origin/main"), None, true), None);
    }

    #[test]
    fn a_detached_head_shows_the_sha_git_would_print() {
        assert_eq!(
            head_label(&HeadState::Detached {
                oid: "0123456789abcdef".into()
            }),
            "0123456"
        );
        assert_eq!(
            head_label(&HeadState::Branch {
                name: "main".into(),
                oid: "0123456".into()
            }),
            "main"
        );
    }

    #[test]
    fn every_parked_operation_has_something_to_say() {
        // Interactive and plain rebase read the same on purpose: git writes
        // `rebase-merge/interactive` for both, so the distinction is not one
        // the repository on disk can make.
        assert_eq!(
            operation_label(RepoOperation::RebaseInteractive),
            operation_label(RepoOperation::Rebase)
        );
        for op in [
            RepoOperation::Merge,
            RepoOperation::Rebase,
            RepoOperation::CherryPick,
            RepoOperation::Revert,
            RepoOperation::Bisect,
            RepoOperation::Am,
        ] {
            assert!(!t(operation_label(op)).is_empty(), "{op:?}");
        }
    }

    #[gpui_kit::test]
    fn commit_action_is_scoped_to_the_message_box(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (_app, mut vcx) = harness(cx);

        let (in_box, outside, window_wide) = vcx.update(|window, cx| {
            let scoped = gpui_kit::KeyContext::parse(COMMIT_KEY_CONTEXT)
                .expect("the context the panel installs parses");
            (
                window.bindings_for_action_in_context(&ScmCommit, scoped),
                window.bindings_for_action_in_context(
                    &ScmCommit,
                    gpui_kit::KeyContext::new_with_defaults(cx.platform_info().os),
                ),
                window.bindings_for_action_in_context(
                    &ToggleFullscreen,
                    gpui_kit::KeyContext::new_with_defaults(cx.platform_info().os),
                ),
            )
        });

        assert!(
            !in_box.is_empty(),
            "the message box installs {COMMIT_KEY_CONTEXT}, and the binding has to live in it"
        );
        assert!(
            outside.is_empty(),
            "outside the box the chord must not commit anything"
        );
        assert!(
            !window_wide.is_empty(),
            "the window keeps its own binding for the same chord"
        );
        if cfg!(target_os = "macos") {
            // The whole point: one chord, two meanings, separated only by the
            // context the box installs. If they ever stopped colliding this
            // test would still pass for the wrong reason, so assert they do.
            assert_eq!(
                in_box[0].keystrokes(),
                window_wide[0].keystrokes(),
                "secondary-enter is shared, and scope is what tells them apart"
            );
        }
    }

    #[gpui_kit::test]
    fn a_commit_draft_follows_its_repository(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);
        let (a, b) = (repo("/a"), repo("/b"));
        let status_a = status_of_repo("/a", Vec::new());
        let status_b = status_of_repo("/b", Vec::new());

        app.update_in(&mut vcx, |app, window, cx| {
            let input = app
                .scm
                .commit_input(&a, &status_a, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            input.update(cx, |state, cx| state.set_value("wip: a", window, cx));

            let input = app
                .scm
                .commit_input(&b, &status_b, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(
                input.read(cx).value(),
                "",
                "another working tree is another message"
            );
            input.update(cx, |state, cx| state.set_value("wip: b", window, cx));

            let input = app
                .scm
                .commit_input(&a, &status_a, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(
                input.read(cx).value(),
                "wip: a",
                "coming back has to bring the draft with it"
            );
            assert_eq!(app.scm.draft(&b), "wip: b");
        });
    }

    #[gpui_kit::test]
    fn a_merge_prefills_the_box_with_gits_own_message(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);
        let key = repo("/a");
        let mut status = status_of_repo("/a", Vec::new());
        status.prefilled_message = Some("Merge branch 'topic'".into());

        app.update_in(&mut vcx, |app, window, cx| {
            let input = app
                .scm
                .commit_input(&key, &status, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(input.read(cx).value(), "Merge branch 'topic'");
        });
    }

    #[gpui_kit::test]
    fn a_rejected_commit_keeps_the_message_it_was_given(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);
        let key = repo("/a");
        let before = status_of_repo("/a", Vec::new());

        app.update_in(&mut vcx, |app, window, cx| {
            let input = app
                .scm
                .commit_input(&key, &before, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            input.update(cx, |state, cx| state.set_value("wip", window, cx));
            app.scm
                .commit_dispatched(key.clone(), before.head.clone(), "wip".into());
            app.scm
                .commit_input(&key, &before, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(
                input.read(cx).value(),
                "wip",
                "dispatch alone is not success"
            );
            app.scm.commit_failed(key.host, &key.root);

            let mut after = before.clone();
            after.head = HeadState::Branch {
                name: "main".into(),
                oid: "2222222".into(),
            };
            app.scm
                .commit_input(&key, &after, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(
                input.read(cx).value(),
                "wip",
                "a later HEAD move cannot clear a failed draft"
            );
            assert_eq!(app.scm.draft(&key), "wip");
        });
    }

    #[gpui_kit::test]
    fn a_landed_commit_clears_only_its_unchanged_draft(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);
        let (a, b) = (repo("/a"), repo("/b"));
        let before = status_of_repo("/a", Vec::new());
        let other = status_of_repo("/b", Vec::new());
        let mut after = before.clone();
        after.head = HeadState::Branch {
            name: "main".into(),
            oid: "2222222".into(),
        };
        let mut other_moved = other.clone();
        other_moved.head = after.head.clone();

        app.update_in(&mut vcx, |app, window, cx| {
            let input = app
                .scm
                .commit_input(&a, &before, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            input.update(cx, |state, cx| state.set_value("sent", window, cx));
            app.scm
                .commit_dispatched(a.clone(), before.head.clone(), "sent".into());
            let input = app
                .scm
                .commit_input(&b, &other, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            input.update(cx, |state, cx| state.set_value("other draft", window, cx));
            app.scm
                .commit_input(&b, &other_moved, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(input.read(cx).value(), "other draft");
            app.scm
                .commit_input(&a, &after, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            // Switching restores first; cleanup follows on the next status
            // reconciliation, exactly as it does in the live panel.
            app.scm
                .commit_input(&a, &after, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(input.read(cx).value(), "");
            assert_eq!(app.scm.draft(&b), "other draft");

            input.update(cx, |state, cx| state.set_value("sent again", window, cx));
            app.scm
                .commit_dispatched(a.clone(), before.head.clone(), "sent again".into());
            input.update(cx, |state, cx| state.set_value("new edits", window, cx));
            app.scm
                .commit_input(&a, &after, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert_eq!(input.read(cx).value(), "new edits");
            assert_eq!(app.scm.draft(&a), "new edits");
        });
    }

    #[gpui_kit::test]
    fn preparing_or_rejecting_an_amend_does_not_arm_draft_cleanup(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);
        let key = repo("/a");
        let before = status_of_repo("/a", Vec::new());
        app.update_in(&mut vcx, |app, window, cx| {
            let input = app
                .scm
                .commit_input(&key, &before, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            input.update(cx, |state, cx| state.set_value("amend draft", window, cx));
            app.scm.toggle_amend();
            assert!(app.scm.prepare_commit(&key, &before, true, cx).is_ok());
            // A cancelled confirmation never reaches commit_dispatched.
            let mut after = before.clone();
            after.head = HeadState::Branch {
                name: "main".into(),
                oid: "2222222".into(),
            };
            app.scm
                .commit_input(&key, &after, MSG_ROWS..=MSG_ROWS_MAX, window, cx);
            assert!(app.scm.amend());
            assert_eq!(input.read(cx).value(), "amend draft");
            input.update(cx, |state, cx| state.set_value("", window, cx));
            assert!(app.scm.prepare_commit(&key, &before, false, cx).is_err());
            assert!(app.scm.amend());
        });
    }

    fn tab_from(json: &str) -> RightPanelTab {
        serde_json::from_str::<CoreConfig>(json)
            .expect("config deserializes")
            .right_panel_tab
    }

    #[gpui_kit::test]
    fn scm_tab_opens_and_config_round_trips(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);

        app.update_in(&mut vcx, |app, window, cx| {
            app.set_right_panel_tab(RightPanelTab::Scm, window, cx)
        });
        let (visible, tab) = app.read_with(&vcx, |app, _| {
            (app.right_panel_visible, app.right_panel_tab)
        });
        assert!(visible);
        assert_eq!(tab, RightPanelTab::Scm);

        // The whole reason the variant was renamed in place: what lands on
        // disk is still `"changes"`, so a build from before this change reads
        // its own config back and stays on the panel the user left open.
        let cfg = CoreConfig {
            right_panel_tab: RightPanelTab::Scm,
            ..Default::default()
        };
        let json = serde_json::to_value(&cfg).expect("config serializes");
        assert_eq!(json["right_panel_tab"], serde_json::json!("changes"));

        assert_eq!(
            tab_from(r#"{"right_panel_tab":"changes"}"#),
            RightPanelTab::Scm
        );
        assert_eq!(tab_from(r#"{"right_panel_tab":"scm"}"#), RightPanelTab::Scm);
        assert_eq!(tab_from(r#"{"right_panel_tab":"git"}"#), RightPanelTab::Scm);
        // Anything unrecognised falls back through `de_lenient` rather than
        // failing the whole file.
        assert_eq!(
            tab_from(r#"{"right_panel_tab":"nonsense"}"#),
            RightPanelTab::Info
        );
    }

    #[gpui_kit::test]
    fn the_new_config_fields_default_to_todays_behaviour(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);

        let cfg = CoreConfig::default();
        assert_eq!(cfg.diff_view, DiffViewMode::Split);
        assert!(!cfg.scm_graph_expanded);

        // Toggling has to survive the round trip through the config, since the
        // panel reads it back on the next launch.
        app.update(&mut vcx, |app, cx| app.scm_toggle_graph(cx));
        assert!(app.read_with(&vcx, |app, _| app.scm.graph().expanded));
        assert!(vcx.update(|_, cx| {
            cx.global::<lyrel_ui_base::config::Config>()
                .scm_graph_expanded
        }));

        app.update(&mut vcx, |app, cx| app.toggle_diff_view_mode(cx));
        assert_eq!(
            vcx.update(|_, cx| cx.global::<lyrel_ui_base::config::Config>().diff_view),
            DiffViewMode::Unified
        );
    }

    #[gpui_kit::test]
    fn a_folded_group_stays_folded_across_rerenders(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        let (app, mut vcx) = harness(cx);

        app.update_in(&mut vcx, |app, window, cx| {
            app.set_right_panel_tab(RightPanelTab::Scm, window, cx);
            app.scm_toggle_group(ScmGroup::Staged, 3, cx);
        });
        vcx.background_executor.run_until_parked();
        vcx.run_until_parked();
        assert!(app.read_with(&vcx, |app, _| app.scm.group_collapsed(ScmGroup::Staged, 3)));

        // And a long untracked list that the user opened by hand stays open,
        // rather than snapping shut again on the count.
        app.update_in(&mut vcx, |app, _window, cx| {
            app.scm_toggle_group(ScmGroup::Untracked, 500, cx)
        });
        vcx.run_until_parked();
        assert!(!app.read_with(&vcx, |app, _| {
            app.scm.group_collapsed(ScmGroup::Untracked, 500)
        }));
    }
}

/// The panel asks git for a lot, from inside `render`. These hold it to
/// asking once and then going quiet.
///
/// The hazard is specific: `scm_refresh` reaches for its cache through
/// `default_global`, which fires the global observers whether or not anything
/// changed, and it is called every frame. A watcher that notified on every one
/// of those would request a frame from inside a frame and never stop.
#[cfg(test)]
mod render_idle_gpui_tests {
    use super::*;
    use crate::daemon::protocol::DaemonMsg;
    use crate::ui::app::{render_probe, test_window};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use lyrel_core::core::config::RightPanelTab;
    use lyrel_ui_base::host_ops::HostId;

    const BUDGET: u64 = 200;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyrel-scm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn git(root: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?} failed");
    }

    fn scm_panel_on(
        cx: &mut TestAppContext,
        root: &Path,
        until: impl Fn(&LyrelApp, &gpui_kit::App) -> bool,
    ) -> (
        Entity<LyrelApp>,
        VisualTestContext,
        crate::daemon::transport::Stream,
    ) {
        let (app, mut vcx, mut pane) = test_window::harness_with_pane(cx);
        DaemonMsg::Cwd(root.to_path_buf())
            .encode(&mut pane)
            .expect("the pane's socket takes the cwd");
        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: None,
        }
        .encode(&mut pane)
        .expect("the pane starts at the shell prompt");
        app.update_in(&mut vcx, |app, _, cx| {
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::Scm;
            cx.notify();
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            app.update_in(&mut vcx, |_, _, cx| cx.notify());
            vcx.background_executor.run_until_parked();
            if app.update_in(&mut vcx, |app, _, cx| until(app, cx)) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the panel never settled on the directory"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        test_window::quiesce(&mut vcx, Some(root));
        (app, vcx, pane)
    }

    fn draws_while_idle(vcx: &mut VisualTestContext) -> u64 {
        test_window::quiesce(vcx, None);
        render_probe::arm(BUDGET);
        vcx.background_executor.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        vcx.background_executor.run_until_parked();
        render_probe::arm(BUDGET);
        // No real-time exposure in the counted window, deliberately. The file
        // tree holds a real filesystem watch, so real time is a channel input
        // arrives on — and a test that spends it here is asking to be handed
        // some. What has to be waited out is waited out in `quiesce` above,
        // where a frame costs nothing.
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(9));
        vcx.background_executor.run_until_parked();
        render_probe::draws()
    }

    /// The only test in this module that waits on `repo.root`, and so the only
    /// one Windows cannot run: since #796 that root is keyed by one spelling
    /// and carries a `Disk` prefix, while the pane's cwd came out of `scratch`
    /// above — `std::fs::canonicalize`, so `\\?\C:\Users\—` and a
    /// `VerbatimDisk` prefix — and the equality below never holds between the
    /// two. The slashes are the red herring; `Path` compares by component, so
    /// `C:/x` and `C:\x` are equal. Spelling `scratch`'s answer the way
    /// `lyrel_core::core::path_spelling` does should lift this, in a change
    /// that can show it green. Its sibling keys off the pane's cwd instead,
    /// and runs everywhere.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_settled_source_control_panel_reaches_render_idle(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("settled");
        git(&root, &["init", "--quiet"]);
        std::fs::write(root.join("a.rs"), "fn main() {}\n").unwrap();
        git(&root, &["add", "a.rs"]);
        std::fs::write(root.join("b.rs"), "// untracked\n").unwrap();

        let want = root.clone();
        let (app, mut vcx, _pane) = scm_panel_on(cx, &root, move |app, cx| {
            app.scm.pane_repo().is_some_and(|r| r.root == want)
                && crate::ui::scm::data::status_of(cx, HostId::LOCAL, &want).is_some()
        });

        let status = app.update_in(&mut vcx, |app, _, cx| {
            crate::ui::scm::data::status_of(
                cx,
                HostId::LOCAL,
                &app.scm.pane_repo().cloned().unwrap().root,
            )
        });
        let status = status.expect("the panel read a status");
        assert_eq!(status.staged().count(), 1, "a.rs is in the index");
        assert_eq!(status.untracked().count(), 1, "b.rs is not");

        assert_eq!(draws_while_idle(&mut vcx), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn unchanged_refresh_stays_quiet_but_external_changes_reach_the_panel(cx: &mut TestAppContext) {
        let _serial = serial();
        let temp = tempfile::tempdir().unwrap();
        let root = lyrel_core::core::path_spelling::local_spelling_buf(
            std::fs::canonicalize(temp.path()).unwrap(),
        );
        git(&root, &["init", "--quiet"]);
        std::fs::write(root.join("before.txt"), "before\n").unwrap();
        let (app, mut vcx, _pane) = scm_panel_on(cx, &root, |app, cx| {
            app.scm.pane_repo().is_some_and(|repo| {
                status_of(cx, repo.host, &repo.root)
                    .is_some_and(|status| status.untracked().count() == 1)
            })
        });
        let (repo, host, _) = app.update_in(&mut vcx, |app, _, cx| {
            app.scm.repository_context(cx).unwrap().into_parts()
        });

        // Render quiescence alone does not mean the real Host read has
        // finished: an equal result can land without drawing. Drain that
        // setup work before bumping its epoch, or the bump supersedes it and
        // the retry waits on a virtual debounce timer while the measured
        // loop below deliberately advances only real time.
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut fresh_since = None;
        loop {
            render_probe::arm(BUDGET);
            vcx.executor().advance_clock(Duration::from_millis(300));
            vcx.run_until_parked();
            let fresh = vcx.update(|_, cx| {
                let data = cx.global::<crate::ui::scm::data::ScmData>();
                !data.is_stale(repo.host, &repo.root)
                    && !data.is_change_pending(repo.host, &repo.root)
            });
            if fresh && render_probe::draws() == 0 {
                if fresh_since.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(400)
                {
                    break;
                }
            } else {
                fresh_since = None;
            }
            assert!(Instant::now() < deadline, "SCM setup never became fresh");
            std::thread::sleep(Duration::from_millis(20));
        }

        // A completed status read is not itself a content change. Exercise
        // the real Host probe, not a hand-inserted cache value.
        for _ in 0..3 {
            render_probe::arm(BUDGET);
            let requested_epoch = app.update_in(&mut vcx, |app, _, cx| {
                let data = cx.global_mut::<crate::ui::scm::data::ScmData>();
                data.bump(repo.host, &repo.root);
                let epoch = data.epoch(repo.host, &repo.root);
                app.scm_refresh(host.clone(), repo.root.clone(), cx);
                epoch
            });
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                vcx.run_until_parked();
                if vcx.update(|_, cx| {
                    !cx.global::<crate::ui::scm::data::ScmData>()
                        .is_stale(repo.host, &repo.root)
                }) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the refresh never completed: requested epoch={requested_epoch}, current={:?}",
                    vcx.update(|_, cx| {
                        let data = cx.global::<crate::ui::scm::data::ScmData>();
                        (
                            data.epoch(repo.host, &repo.root),
                            data.is_stale(repo.host, &repo.root),
                            data.is_change_pending(repo.host, &repo.root),
                            data.is_subscribed(repo.host, &repo.root),
                        )
                    })
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            vcx.run_until_parked();
            assert_eq!(render_probe::draws(), 0, "unchanged status owes no frame");
        }

        // Keeping an equal snapshot must not suppress the next real change,
        // including the decoration index consumed by the Files panel.
        std::fs::write(root.join("after.txt"), "after\n").unwrap();
        app.update_in(&mut vcx, |app, _, cx| {
            cx.global_mut::<crate::ui::scm::data::ScmData>()
                .bump(repo.host, &repo.root);
            app.scm_refresh(host.clone(), repo.root.clone(), cx);
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            vcx.run_until_parked();
            if vcx.debug_bounds("scm-row-Untracked-after.txt").is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "the new change never appeared");
            std::thread::sleep(Duration::from_millis(20));
        }
        vcx.update(|_, cx| {
            let status = status_of(cx, repo.host, &repo.root).unwrap();
            assert_eq!(status.total_entries, 2);
            let index = crate::ui::scm_snapshot::index_of(cx, repo.host, &repo.root).unwrap();
            assert_eq!(index.file("after.txt"), Some(DecoStatus::Untracked));
        });
    }

    #[gpui_kit::test]
    fn a_directory_with_no_repository_reaches_render_idle(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("bare");
        std::fs::write(root.join("notes.txt"), "").unwrap();

        // Nothing here is a repository, so `git status` must never be reached
        // — and the panel must not spin looking for one that is not coming.
        let want = root.clone();
        let (app, mut vcx, _pane) = scm_panel_on(cx, &root, move |app, _cx| {
            app.scm.roots.contains_key(&(HostId::LOCAL, want.clone()))
        });
        assert!(
            app.update_in(&mut vcx, |app, _, _| app
                .scm
                .roots
                .values()
                .all(|(_, r)| r.is_none())),
            "no root was resolved for a directory that is not a repository"
        );
        assert!(
            app.update_in(&mut vcx, |app, _, _| app.scm.pane_repo().is_none()),
            "and no status was ever asked for"
        );
        assert_eq!(draws_while_idle(&mut vcx), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn wait_for_created_repository(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        root: &Path,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            vcx.executor().advance_clock(Duration::from_millis(300));
            vcx.run_until_parked();
            let recognized = app.update_in(vcx, |app, window, cx| {
                matches!(
                    app.github_target(window, cx),
                    crate::ui::github::GhTarget::Ready { repo, .. } if repo.root == root
                ) && app.scm.pane_repo().is_some_and(|repo| {
                    repo.root == root
                        && status_of(cx, repo.host, &repo.root).is_some_and(|status| {
                            status
                                .untracked()
                                .any(|entry| entry.path.text == "created.txt")
                        })
                })
            });
            if recognized {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Changes/GitHub did not discover {}: {}",
                root.display(),
                app.read_with(vcx, |app, cx| format!(
                    "pane root={:?}, panel root={:?}, remote counts={:?}",
                    cx.global::<crate::ui::scm::status_cache::GitStatusCache>()
                        .repo_root_for(HostId::LOCAL, root),
                    app.scm.pane_repo().map(|repo| &repo.root),
                    app.github
                        .remotes
                        .iter()
                        .map(|(repo, lookup)| (
                            &repo.root,
                            match lookup {
                                crate::ui::github::RemoteLookup::Loading { .. } => None,
                                crate::ui::github::RemoteLookup::Ready { list, .. } =>
                                    Some(list.len()),
                            }
                        ))
                        .collect::<Vec<_>>()
                ))
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn command_finished(pane: &mut crate::daemon::transport::Stream) {
        for at_prompt in [false, true] {
            DaemonMsg::Prompt {
                active: true,
                at_prompt,
                last_exit: Some(0),
            }
            .encode(pane)
            .unwrap();
        }
    }

    fn create_repository_after_lookup(cx: &mut TestAppContext, nested: bool, cloned: bool) {
        let _serial = serial();
        let temp = tempfile::tempdir().unwrap();
        let parent = lyrel_core::core::path_spelling::local_spelling_buf(
            std::fs::canonicalize(temp.path()).unwrap(),
        );
        let root = parent.join("destination");
        std::fs::create_dir(&root).unwrap();
        if nested {
            git(&parent, &["init", "--quiet"]);
        }
        let want = root.clone();
        let (app, mut vcx, _pane) = scm_panel_on(cx, &root, move |app, _| {
            app.scm.roots.contains_key(&(HostId::LOCAL, want.clone()))
                || app.scm.pane_repo().is_some()
        });
        if cloned {
            let source = parent.join("source");
            std::fs::create_dir(&source).unwrap();
            git(&source, &["init", "--quiet"]);
            git(
                &source,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "--quiet",
                    "--allow-empty",
                    "-m",
                    "initial",
                ],
            );
            git(&parent, &["clone", "--quiet", "source", "destination"]);
            git(
                &root,
                &[
                    "remote",
                    "set-url",
                    "origin",
                    "https://github.com/dlivxpr/lyrel.git",
                ],
            );
        } else {
            git(&root, &["init", "--quiet"]);
            git(
                &root,
                &[
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/dlivxpr/lyrel.git",
                ],
            );
        }
        std::fs::write(root.join("created.txt"), "new repository\n").unwrap();
        // No command-completion mark: shells and tools may change repositories
        // without reporting a prompt boundary to the terminal.
        wait_for_created_repository(&app, &mut vcx, &root);
    }

    #[gpui_kit::test]
    fn initialized_repository_replaces_a_cached_negative_lookup(cx: &mut TestAppContext) {
        create_repository_after_lookup(cx, false, false);
    }

    #[gpui_kit::test]
    fn initialized_repository_replaces_a_cached_parent_lookup(cx: &mut TestAppContext) {
        create_repository_after_lookup(cx, true, false);
    }

    #[gpui_kit::test]
    fn cloned_repository_replaces_a_cached_parent_lookup(cx: &mut TestAppContext) {
        create_repository_after_lookup(cx, true, true);
    }

    #[gpui_kit::test]
    fn added_remote_replaces_a_cached_empty_remote_list(cx: &mut TestAppContext) {
        let _serial = serial();
        let temp = tempfile::tempdir().unwrap();
        let root = lyrel_core::core::path_spelling::local_spelling_buf(
            std::fs::canonicalize(temp.path()).unwrap(),
        );
        git(&root, &["init", "--quiet"]);
        let (app, mut vcx, mut pane) =
            scm_panel_on(cx, &root, |app, _| app.scm.pane_repo().is_some());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, window, cx| {
                matches!(
                    app.github_target(window, cx),
                    crate::ui::github::GhTarget::NoRemote { .. }
                )
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "initial remote lookup did not finish"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/dlivxpr/lyrel.git",
            ],
        );
        std::fs::write(root.join("created.txt"), "new remote\n").unwrap();
        command_finished(&mut pane);
        wait_for_created_repository(&app, &mut vcx, &root);
    }

    /// The tree view and the filter, end to end over a real repository: the
    /// rows that come out are the ones the pure helpers promise, drawn.
    #[gpui_kit::test]
    fn the_changes_list_folds_into_a_tree_and_filters_by_path(cx: &mut TestAppContext) {
        let _serial = serial();
        lyrel_ui_base::config::pin_test_config_dir();
        let root = scratch("tree");
        git(&root, &["init", "--quiet"]);
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("src/ui/a.rs"), "a\n").unwrap();
        std::fs::write(root.join("src/ui/b.rs"), "b\n").unwrap();
        std::fs::write(root.join("docs/readme.md"), "r\n").unwrap();

        // Keyed off the root the panel resolved, not off `root`: on Windows
        // `scratch` hands back a `\\?\` verbatim path that never compares
        // equal to git's spelling of the same directory — see the note on
        // `a_settled_source_control_panel_reaches_render_idle`.
        let (app, mut vcx, _pane) = scm_panel_on(cx, &root, |app, cx| {
            app.scm.pane_repo().is_some_and(|r| {
                crate::ui::scm::data::status_of(cx, r.host, &r.root)
                    .is_some_and(|s| s.untracked().count() == 3)
            })
        });
        let drawn = |vcx: &mut VisualTestContext, what: &'static str| {
            app.update_in(vcx, |_, _, cx| cx.notify());
            vcx.run_until_parked();
            vcx.debug_bounds(what).is_some()
        };
        let a = "scm-row-Untracked-src/ui/a.rs";
        let readme = "scm-row-Untracked-docs/readme.md";
        let src_ui = "scm-dir-Untracked-src/ui";

        // The flat list is the default, and it has no directory rows.
        assert!(drawn(&mut vcx, a));
        assert!(!drawn(&mut vcx, src_ui));

        // `src` holds nothing but `ui`, so the two share one row.
        app.update(&mut vcx, |app, cx| app.scm_toggle_changes_tree(cx));
        assert!(vcx.update(|_, cx| {
            cx.global::<lyrel_ui_base::config::Config>()
                .scm_changes_tree
        }));
        assert!(drawn(&mut vcx, src_ui));
        assert!(!drawn(&mut vcx, "scm-dir-Untracked-src"));
        assert!(drawn(&mut vcx, "scm-dir-Untracked-docs"));
        assert!(drawn(&mut vcx, a));

        // Folding the directory keeps its row and hides what is under it once
        // the adaptive disclosure collapse settles.
        {
            use gpui_kit::test::TestWindowExt as _;
            app.update_in(&mut vcx, |app, _window, cx| {
                app.scm.toggle_dir(ScmGroup::Untracked, "src/ui".into());
                cx.notify();
            });
            vcx.update(|window, cx| window.render_frame(cx));
            vcx.executor().advance_clock(Duration::from_millis(200));
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            });
        }
        assert!(drawn(&mut vcx, src_ui));
        assert!(!drawn(&mut vcx, a));
        assert!(drawn(&mut vcx, readme));

        // A filter drops what does not match — and opens the folded
        // directory the match is in.
        app.update_in(&mut vcx, |app, window, cx| {
            let input = app.scm.filter.clone().expect("the filter row was drawn");
            input.update(cx, |state, cx| state.set_value("UI A", window, cx));
        });
        assert!(drawn(&mut vcx, a));
        assert!(!drawn(&mut vcx, "scm-row-Untracked-src/ui/b.rs"));
        assert!(!drawn(&mut vcx, readme));
        assert!(!drawn(&mut vcx, "scm-dir-Untracked-docs"));

        // The same filter narrows the flat list too.
        app.update(&mut vcx, |app, cx| app.scm_toggle_changes_tree(cx));
        assert!(drawn(&mut vcx, a));
        assert!(!drawn(&mut vcx, readme));
        assert!(!drawn(&mut vcx, src_ui));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn native_ssh_pane_resolves_sftp_host_target_for_scm(cx: &mut TestAppContext) {
        let _guard = serial();
        let (app, mut vcx, mut pane) = test_window::harness_with_pane(cx);
        DaemonMsg::RemoteContext(Some(crate::daemon::protocol::RemoteContext {
            kind: crate::daemon::protocol::RemoteKind::NativeSsh,
            target: "A100".into(),
            argv: Vec::new(),
        }))
        .encode(&mut pane)
        .expect("the pane's socket takes remote context");
        DaemonMsg::Cwd(PathBuf::from("/home/xyz/pycode/intenter-api"))
            .encode(&mut pane)
            .expect("the pane's socket takes the remote cwd");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let target = loop {
            vcx.background_executor.run_until_parked();
            if let Some(target) =
                app.update_in(&mut vcx, |app, window, cx| app.scm_pane_target(window, cx))
            {
                break target;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "native-SSH pane with a reported cwd must resolve an SftpHost SCM target"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };

        let (host, cwd) = target;
        assert_eq!(cwd, PathBuf::from("/home/xyz/pycode/intenter-api"));
        assert!(
            !host.id().is_local(),
            "native-SSH SCM target must use a non-local SftpHost"
        );
        app.update_in(&mut vcx, |_, _, cx| {
            assert!(
                lyrel_ui_base::host_registry::HostRegistry::get(cx, host.id()).is_some(),
                "native-SSH SftpHost must be registered in HostRegistry for ScmData probes"
            );
        });
    }

    #[gpui_kit::test]
    fn adaptive_tree_disclosure_for_git_groups_and_dirs(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        use lyrel_core::core::config::MotionPreference;
        use lyrel_ui_base::config::Config;

        let _guard = serial();
        let root = scratch("scm-adaptive-disclosure");
        git(&root, &["init", "--quiet"]);
        std::fs::create_dir_all(root.join("small")).unwrap();
        std::fs::create_dir_all(root.join("large")).unwrap();
        for i in 0..4 {
            std::fs::write(root.join(format!("small/s{i}.rs")), "s\n").unwrap();
        }
        git(&root, &["add", "small"]);
        for i in 0..25 {
            std::fs::write(root.join(format!("large/l{i:02}.rs")), "l\n").unwrap();
        }

        let (app, mut vcx, _pane) = scm_panel_on(cx, &root, |app, cx| {
            app.scm.pane_repo().is_some_and(|r| {
                crate::ui::scm::data::status_of(cx, r.host, &r.root)
                    .is_some_and(|s| s.entries.len() == 29)
            })
        });
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().motion_preference = MotionPreference::Allow;
            crate::ui::motion::apply(cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });

        // 1. Staged group (4 files <= 20 -> 160ms): collapse animates and is still running at 40ms.
        app.update_in(&mut vcx, |app, _window, cx| {
            app.scm_toggle_group(ScmGroup::Staged, 4, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.simulate_next_frame(cx) > 0,
                "collapsing Staged group must schedule animation frames"
            );
        });
        vcx.executor().advance_clock(Duration::from_millis(40));
        let mid_h = vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            f32::from(window.find("scm-group-subtree-Staged").bounds().size.height)
        });
        assert!(
            mid_h > 1.0,
            "collapsing Staged group still has visible height at 40ms"
        );

        // Mid-flight reversal back to expanded:
        app.update_in(&mut vcx, |app, _window, cx| {
            app.scm_toggle_group(ScmGroup::Staged, 4, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        vcx.executor().advance_clock(Duration::from_millis(200));
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "reversed Staged group must settle with 0 idle frames"
            );
        });

        // 2. Untracked group (25 files > 20 -> 90ms adaptive step-down): settles by 100ms.
        app.update_in(&mut vcx, |app, _window, cx| {
            app.scm_toggle_group(ScmGroup::Untracked, 25, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        vcx.executor().advance_clock(Duration::from_millis(100));
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "> 20 rows Untracked group (90ms) must settle by 100ms"
            );
        });

        // 3. Under Off (Reduce), toggling settles in 0 frames immediately.
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().motion_preference = MotionPreference::Reduce;
            crate::ui::motion::apply(cx);
        });
        app.update_in(&mut vcx, |app, _window, cx| {
            app.scm_toggle_group(ScmGroup::Staged, 4, cx);
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "Off must schedule 0 frames on Git group disclosure"
            );
            assert!(window.try_find("scm-group-subtree-Staged").is_none());
        });

        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The action strip is the one place in the panel where a hover reveal sits
/// under the pointer it is reacting to, so it is the one place where "is the
/// row hovered" and "can the row's hitbox be seen from here" can disagree.
#[cfg(test)]
mod action_strip_gpui_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use gpui_kit::{
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
        PlatformInput, Point, Render, TestAppContext, VisualTestContext, point,
    };

    /// A file row in miniature: a group, something to hover on the left, the
    /// real strip on the right with one button-sized child in it, and the
    /// row's own click handler — the one that opens the diff overlay, and the
    /// one a click on the strip must never reach.
    #[derive(Default)]
    struct Row {
        row_clicks: Rc<Cell<usize>>,
    }

    impl Render for Row {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let id = SharedString::from("row");
            let clicks = self.row_clicks.clone();
            // Off the origin, because a fresh test window's pointer sits at
            // (0, 0) and a row under it would start out hovered.
            div().pt(px(50.)).pl(px(50.)).child(
                div()
                    .id(id.clone())
                    .group(id.clone())
                    .relative()
                    .w(px(300.))
                    .h(px(ROW_H))
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
                    .child(
                        action_strip(&id, 0x00EEEEEE).child(
                            div()
                                .w(px(TILE_SIZE_XS))
                                .h(px(TILE_SIZE_XS))
                                .debug_selector(|| "scm-action".into()),
                        ),
                    ),
            )
        }
    }

    fn hover(vcx: &mut VisualTestContext, at: Point<Pixels>) {
        vcx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: at,
                    pressed_button: None,
                    modifiers: Modifiers::none(),
                }),
                cx,
            );
            window.refresh();
        });
        vcx.run_until_parked();
    }

    fn click(vcx: &mut VisualTestContext, at: Point<Pixels>) {
        hover(vcx, at);
        vcx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                }),
                cx,
            );
            window.refresh();
        });
        vcx.run_until_parked();
    }

    #[gpui_kit::test]
    fn the_strip_survives_the_pointer_reaching_it(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Row::default());
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("scm-action").is_none(),
            "an unhovered row draws no buttons"
        );

        hover(&mut vcx, point(px(70.), px(62.)));
        let strip = vcx
            .debug_bounds("scm-action")
            .expect("hovering the row reveals the buttons");

        // The whole point of the strip: the pointer travels right, onto it.
        hover(&mut vcx, strip.center());
        assert!(
            vcx.debug_bounds("scm-action").is_some(),
            "the buttons are still drawn with the pointer on top of them"
        );
    }

    /// What `occlude()` used to buy, and what replaced it.
    #[gpui_kit::test]
    fn a_click_on_the_strip_never_reaches_the_row(cx: &mut TestAppContext) {
        let row = Row::default();
        let clicks = row.row_clicks.clone();
        let window = cx.add_window(|_, _| row);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();

        click(&mut vcx, point(px(70.), px(62.)));
        assert_eq!(clicks.get(), 1, "clicking the row opens the diff");

        let strip = vcx
            .debug_bounds("scm-action")
            .expect("the row is hovered, so the strip is up");
        click(&mut vcx, strip.center());
        assert_eq!(
            clicks.get(),
            1,
            "but a click on the strip belongs to the strip"
        );
    }
}
