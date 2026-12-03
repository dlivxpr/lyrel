//! The right panel's GitHub tab: the list of issues or pull requests.
//!
//! State and fetching live in [`crate::ui::github`]; the single-item view in
//! [`crate::ui::github::detail`]. This file draws the chrome over the list —
//! which repository, which kind, which state, which label — and the rows.

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{AnyElement, Context, SharedString, Window, div, prelude::*, px, relative, rems};

use lyrel_insights::github::stack::{Cell, StackRow};
use lyrel_insights::github::{
    ApiError, CheckState, GitHubRemote, Item, ItemState, Kind, Label, RepoSlug, StateFilter,
};

use crate::ui::app::LyrelApp;
use crate::ui::github::rows::{GLYPH, ROW_H, stack_glyph, stack_trunk};
use crate::ui::github::{GhTarget, now_unix};
use crate::ui::right_panel::{META, ROW_FILL_RADIUS, ROW_INSET, TAB_TEXT, TEXT, TEXT_INSET};
use crate::ui::scm::path::relative_time;
use crate::ui::scm::state::RepoKey;
use crate::ui::window_chrome::{CONTENT_INSET, TILE_GLYPH_XS, TILE_SIZE_XS};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

/// How many label chips a hovered row shows before the age.
const MAX_ROW_LABELS: usize = 3;
/// The widest a hovered row lets its author get before truncating it.
const AUTHOR_MAX_W: f32 = 96.;
/// What a hovered row leaves of its title, however much meta it shows.
const TITLE_MIN_W: f32 = 48.;
/// The pinned rows' height — the Info tab's row pitch.
const PINNED_ROW_H: f32 = 28.;
/// The segmented switches' cells.
const SWITCH_H: f32 = 22.;
/// The pinned header borrows the Git tab's grammar for its own pinned block:
/// 10px between its parts, 14px before the list, and a side inset 2px further
/// in than the list's, so the switches read as controls rather than rows.
const PINNED_GAP: f32 = 10.;
const LIST_GAP: f32 = 14.;
const PINNED_INSET: f32 = 14.;

impl LyrelApp {
    pub(crate) fn render_panel_github(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.title_bridge.begin_github_panel_render();
        let target = self.github_target(window, cx);
        // No trailing tile: on macOS that would add a "GitHub" heading row no
        // other tab has, just to hold ↻. Refresh sits with the repository's
        // other actions instead — in the repo row, and in a detail's header.
        let title = self.panel_title(t(L10nKey::PanelGitHubTitle), None, None, window, cx);
        let (host, repo, remotes, chosen) = match target {
            GhTarget::NoPane => {
                let body = self.panel_empty(
                    t(L10nKey::PanelNoWorkingDirectory),
                    Some(t(L10nKey::PanelNoWorkingDirectoryHint)),
                    cx,
                );
                return self.github_shell(title, Vec::new(), body);
            }
            GhTarget::Pending => {
                let body = self.panel_empty(t(L10nKey::PanelLoading), None, cx);
                return self.github_shell(title, Vec::new(), body);
            }
            GhTarget::NotARepo => {
                let body = self.panel_empty(
                    t(L10nKey::PanelNotAGitRepo),
                    Some(t(L10nKey::PanelNotAGitRepoHint)),
                    cx,
                );
                return self.github_shell(title, Vec::new(), body);
            }
            GhTarget::NoRemote { repo } => {
                let body = self.panel_empty(
                    t(L10nKey::GitHubNoRemote),
                    Some(t(L10nKey::GitHubNoRemoteHint)),
                    cx,
                );
                let body = v_flex()
                    .gap(px(8.))
                    .child(body)
                    .child(
                        h_flex().px(px(TEXT_INSET)).child(
                            Button::new("panel-github-refresh-empty")
                                .ghost()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label(t(L10nKey::GitHubRefresh))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.github_refresh(Some(repo.clone()), cx);
                                })),
                        ),
                    )
                    .into_any_element();
                return self.github_shell(title, Vec::new(), body);
            }
            GhTarget::Ready {
                host,
                repo,
                remotes,
                chosen,
            } => (host, repo, remotes, chosen),
        };

        // A detail belongs to the repository it was opened from. The detail
        // itself reads in the document area now; if the pane has since moved
        // to another repository, the document closes with it, and the list of
        // the repository shown is what the panel is about.
        if let Some((slug, _)) = self.github.open.clone()
            && slug != chosen.slug
        {
            self.github_close_detail(window, cx);
        }

        let query = self.github_query(&chosen.slug);
        self.github_ensure_list(&query, cx);

        let mut pinned = vec![self.github_repo_row(&repo, &remotes, &chosen, cx)];
        // The pull request the pane is working on, one click from the list
        // whichever way the list is switched.
        if let Some(item) = self.github_branch_pull(host, &repo, &remotes, &chosen, cx) {
            let branch = self
                .github
                .branches
                .get(&repo)
                .and_then(|b| b.head.as_ref())
                .map(|h| h.branch.clone())
                .unwrap_or_default();
            pinned.push(self.github_branch_pull_row(&chosen.slug, &branch, &item, cx));
        }
        pinned.push(self.github_switch_row(cx));
        if let Some(label) = self.github.label.clone() {
            pinned.push(self.github_label_filter_row(&label, cx));
        }
        // The Git tab's gap under its pinned block, so the header reads as
        // one unit and the list starts clear of it.
        pinned.push(div().flex_none().h(px(LIST_GAP)).into_any_element());
        let body = self.github_list_body(&chosen.slug, cx);
        self.github_shell(title, pinned, body)
    }

    /// Title, the rows pinned under it, and a body that scrolls on its own.
    fn github_shell(
        &self,
        title: AnyElement,
        pinned: Vec<AnyElement>,
        body: AnyElement,
    ) -> AnyElement {
        let scroll = &self.github.list_scroll;
        let scroller = div()
            .id("panel-github-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .child(body);
        v_flex()
            .flex_1()
            .min_h_0()
            .relative()
            .child(self.title_bridge.github_shell_viewport_probe())
            .child(title)
            .children(pinned)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.title_bridge.github_list_viewport_probe())
                    .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                        "panel-github-scrollbar",
                        scroller,
                        scroll,
                    )),
            )
            .into_any_element()
    }

    pub(crate) fn github_refresh_tile(
        &self,
        id: &'static str,
        repo: Option<RepoKey>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.github.connecting
            || self.github.lists.values().any(|l| l.loading)
            || self.github.details.values().any(|d| d.loading);
        github_tile(
            id,
            if busy {
                Icon::new(IconName::LoaderCircle)
            } else {
                Icon::empty().path("icons/refresh.svg")
            },
            t(L10nKey::GitHubRefresh),
            cx,
        )
        .on_click(cx.listener(move |this, _, _window, cx| {
            this.github_refresh(repo.clone(), cx);
        }))
        .into_any_element()
    }

    /// `owner/name` with the remote it came from, a picker when there are
    /// several, and a way out to the browser.
    fn github_repo_row(
        &self,
        repo: &RepoKey,
        remotes: &[GitHubRemote],
        chosen: &GitHubRemote,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;
        let url = chosen.slug.web_url();
        let name = h_flex()
            .flex_1()
            .min_w_0()
            .items_baseline()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(chosen.slug.full()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(rems(META))
                    .text_color(muted)
                    .child(chosen.remote.clone()),
            );
        let picker: AnyElement = if remotes.len() > 1 {
            let app = cx.entity().downgrade();
            let repo = repo.clone();
            let remotes: Vec<GitHubRemote> = remotes.to_vec();
            let current = chosen.remote.clone();
            div()
                .flex_1()
                .min_w_0()
                .ml(px(-6.))
                .child(
                    Button::new("panel-github-remote")
                        .ghost()
                        .small()
                        .dropdown_caret(true)
                        .child(name.line_height(relative(1.)))
                        .w_full()
                        .h(rems(24. / 16.))
                        .pl(px(6.))
                        .rounded(px(5.))
                        .dropdown_menu_with_anchor(
                            gpui_kit::Anchor::TopLeft,
                            move |menu, _window, _cx| {
                                let mut menu = menu
                                    .min_w(px(200.))
                                    .item(PopupMenuItem::label(t(L10nKey::GitHubShowRemote)));
                                for r in &remotes {
                                    let label = format!("{}  {}", r.remote, r.slug.full());
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .checked(r.remote == current)
                                            .on_click({
                                                let app = app.clone();
                                                let repo = repo.clone();
                                                let name = r.remote.clone();
                                                move |_, window, cx| {
                                                    let _ = app.update(cx, |this, cx| {
                                                        this.github
                                                            .remote_pick
                                                            .insert(repo.clone(), name.clone());
                                                        this.github_close_detail(window, cx);
                                                    });
                                                }
                                            }),
                                    );
                                }
                                menu
                            },
                        ),
                )
                .into_any_element()
        } else {
            name.into_any_element()
        };
        h_flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .min_h(px(PINNED_ROW_H))
            .pl(px(TEXT_INSET))
            .pr(px(CONTENT_INSET))
            .text_size(rems(TEXT))
            .child(
                Icon::empty()
                    .path("icons/github.svg")
                    .xsmall()
                    .text_color(muted),
            )
            .child(picker)
            .child(self.github_refresh_tile("panel-github-refresh", Some(repo.clone()), cx))
            .child(
                github_tile(
                    "panel-github-open-repo",
                    Icon::new(IconName::ExternalLink),
                    t(L10nKey::GitHubOpenOnGitHub),
                    cx,
                )
                .on_click(move |_, window, cx| {
                    lyrel_ui_base::external_link::open_external_link(
                        &url,
                        lyrel_ui_base::external_link::ExternalLinkSource::GitHub,
                        window,
                        cx,
                    );
                }),
            )
            .into_any_element()
    }

    /// The pane's branch's pull request, under a caption naming the branch:
    /// its state, number and title, and — once its detail has been read — how
    /// its checks stand. A list row in every other respect, so it rests
    /// unfilled and lights up on hover, or while its detail is the one open.
    fn github_branch_pull_row(
        &self,
        slug: &RepoSlug,
        branch: &str,
        item: &Item,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let number = item.number;
        let key = (slug.clone(), number);
        let rollup = self
            .github
            .details
            .get(&key)
            .and_then(|d| d.detail.as_ref())
            .and_then(|d| d.checks.as_ref())
            .and_then(|c| c.rollup());
        let open = self.github.open.as_ref() == Some(&key);
        let slug = slug.clone();
        let title = SharedString::from(item.title.clone());
        let caption = h_flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .px(px(TEXT_INSET))
            .text_size(rems(META))
            .text_color(muted)
            .child(
                Icon::empty()
                    .path("icons/git-branch.svg")
                    .xsmall()
                    .text_color(muted),
            )
            .child(div().flex_none().child(t(L10nKey::GitHubThisBranch)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(mono.clone())
                    .child(branch.to_string()),
            );
        let item_state = item.state;
        let row_title = item.title.clone();
        let row = h_flex()
            .id("panel-github-branch-pull")
            .relative()
            .child(
                self.title_bridge
                    .github_row_probe(slug.clone(), number, true),
            )
            .items_center()
            .gap(px(8.))
            .h(px(ROW_H))
            .w_full()
            .px(px(ROW_INSET))
            .rounded(ROW_FILL_RADIUS)
            .cursor_pointer()
            .when(open, |r| r.bg(gpui_kit::rgb(sf.selected)))
            .hover(|s| s.bg(gpui_kit::rgb(sf.hover)))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(title.clone()).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let was_closed = this.document_front().is_none();
                let row_bounds = this.title_bridge.visible_github_row_bounds(&slug, number);
                this.github_open_detail(slug.clone(), number, window, cx);
                this.begin_side_panel_open_bridge(
                    crate::ui::title_bridge::TitleBridgeSpec {
                        surface: crate::ui::tab::OverlayTop::Github,
                        source: crate::ui::title_bridge::BridgeSource::Github {
                            slug: slug.clone(),
                            number,
                        },
                        icon: crate::ui::title_bridge::BridgeIcon::Github {
                            state: item_state,
                            is_pr: true,
                        },
                        label: row_title.clone(),
                        from: row_bounds,
                        was_closed,
                    },
                    window,
                    cx,
                );
            }))
            .child(div().flex_none().child(state_glyph(item.state, true, cx)))
            .child(
                div()
                    .flex_none()
                    .text_size(rems(META))
                    .font_family(mono)
                    .text_color(muted)
                    .child(format!("#{number}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(TEXT))
                    .text_color(gpui_kit::rgb(if open {
                        sf.text_selected
                    } else {
                        sf.text_resting
                    }))
                    .child(item.title.clone()),
            )
            .children(rollup.map(|s| check_glyph(s, cx)));
        v_flex()
            .flex_none()
            .gap(px(4.))
            .pt(px(PINNED_GAP))
            .child(caption)
            .child(div().px(px(CONTENT_INSET)).child(row))
            .into_any_element()
    }

    /// Issues | Pull Requests on the left, Open | Closed on the right.
    fn github_switch_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.github.kind;
        let state = self.github.state;
        let kinds = [
            (Kind::Issues, t(L10nKey::GitHubIssues)),
            (Kind::Pulls, t(L10nKey::GitHubPulls)),
        ];
        let states = [
            (StateFilter::Open, t(L10nKey::GitHubOpen)),
            (StateFilter::Closed, t(L10nKey::GitHubClosed)),
        ];
        let kind_cells = kinds.into_iter().enumerate().map(|(i, (k, label))| {
            switch_cell(("panel-github-kind", i), label, k == kind, cx)
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.github.kind = k;
                    this.github.list_scroll.set_offset(Default::default());
                    cx.notify();
                }))
                .into_any_element()
        });
        let state_cells = states.into_iter().enumerate().map(|(i, (s, label))| {
            switch_cell(("panel-github-state", i), label, s == state, cx)
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.github.state = s;
                    this.github.list_scroll.set_offset(Default::default());
                    cx.notify();
                }))
                .into_any_element()
        });
        h_flex()
            .flex_none()
            .items_center()
            .justify_between()
            .flex_wrap()
            // Wrapped onto two lines in a narrow panel, the pairs sit as far
            // apart as the header's parts do, or the two selected pills stack
            // into one lump.
            .gap_x(px(8.))
            .gap_y(px(PINNED_GAP))
            .px(px(PINNED_INSET))
            .pt(px(PINNED_GAP))
            .child(h_flex().gap(px(2.)).children(kind_cells))
            .child(h_flex().gap(px(2.)).children(state_cells))
            .into_any_element()
    }

    fn github_label_filter_row(&self, label: &str, cx: &mut Context<Self>) -> AnyElement {
        let known = self
            .github
            .lists
            .values()
            .flat_map(|l| l.items.iter())
            .flat_map(|i| i.labels.iter())
            .find(|l| l.name == label)
            .cloned()
            .unwrap_or(Label {
                name: label.to_string(),
                color: None,
            });
        h_flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .min_h(px(PINNED_ROW_H - 4.))
            .px(px(PINNED_INSET))
            .pt(px(PINNED_GAP))
            .child(label_chip(&known, cx))
            .child(
                github_tile(
                    "panel-github-clear-label",
                    Icon::new(IconName::Close),
                    t(L10nKey::GitHubClearLabel),
                    cx,
                )
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.github.label = None;
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    fn github_list_body(&mut self, slug: &RepoSlug, cx: &mut Context<Self>) -> AnyElement {
        let query = self.github_query(slug);
        let authenticated = self.github_authenticated();
        let Some(cache) = self.github.lists.get(&query) else {
            return self.panel_empty(t(L10nKey::PanelLoading), None, cx);
        };
        let items = cache.items.clone();
        let display_rows = cache.rows.clone();
        let selected = cache.selected;
        let error = cache.error.clone();
        let next_page = cache.next_page;
        let loading = cache.loading;
        let loaded = cache.loaded;

        let mut body = v_flex().pb(px(12.));
        if let Some(err) = &error {
            let (text, hint) = describe_error(err, authenticated);
            body = body.child(self.panel_empty(&text, hint.as_deref(), cx));
        }
        // An empty page with more behind it is not "no issues": `/issues`
        // pages filtered to one kind can come back empty (see `api::list`).
        if items.is_empty() && next_page.is_none() {
            if error.is_none() {
                let text = if loaded && !loading {
                    match query.kind {
                        Kind::Issues => t(L10nKey::GitHubNoIssues),
                        Kind::Pulls => t(L10nKey::GitHubNoPulls),
                    }
                } else {
                    t(L10nKey::PanelLoading)
                };
                body = body.child(self.panel_empty(text, None, cx));
            }
            return body.into_any_element();
        }
        let now = now_unix();
        let key_query = query.clone();
        let mut rows = v_flex()
            .id(SharedString::from(format!(
                "panel-github-rows-{}",
                slug.full()
            )))
            .test_support()
            .role(gpui_kit::Role::ListBox)
            .aria_label(t(match query.kind {
                Kind::Issues => L10nKey::GitHubIssues,
                Kind::Pulls => L10nKey::GitHubPulls,
            }))
            .track_focus(&self.github.list_focus)
            .focus_visible(|style| style.border_1().border_color(cx.theme().primary))
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.github.list_focus, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.github_list_key_down(&key_query, event, window, cx);
            }))
            .px(rems(CONTENT_INSET / 16.));
        for row in display_rows.iter() {
            match row {
                StackRow::Item { source_ix, cells } => {
                    let item = &items[*source_ix];
                    rows = rows.child(self.github_item_row(
                        slug,
                        item,
                        cells,
                        selected == Some(item.number),
                        now,
                        cx,
                    ));
                }
                StackRow::Trunk { source_ix } => {
                    let item = &items[*source_ix];
                    if let Some(pull) = &item.pull {
                        rows = rows.child(stack_trunk(item.number, &pull.base_ref, cx));
                    }
                }
            }
        }
        body = body.child(rows);
        if let Some(page) = next_page {
            let q = query.clone();
            body = body.child(
                h_flex().px(px(CONTENT_INSET)).pt(px(4.)).child(
                    Button::new("panel-github-more")
                        .ghost()
                        .small()
                        .w_full()
                        .loading(loading)
                        .label(t(L10nKey::GitHubLoadMore))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.github_fetch_list(q.clone(), page, cx);
                        })),
                ),
            );
        }
        body.into_any_element()
    }

    /// One line per item: state glyph, `#number`, title. The labels, the
    /// author and the age of the last update wait for the pointer — the
    /// resting list reads as a column of titles, and hovering a row answers
    /// "what labels, whose, how fresh" without a second line under every one
    /// of them.
    fn github_item_row(
        &self,
        slug: &RepoSlug,
        item: &Item,
        cells: &[Cell],
        selected: bool,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let number = item.number;
        let slug = slug.clone();
        let hovered = self.github.hovered == Some(number);
        let title = SharedString::from(item.title.clone());
        let labels = item
            .labels
            .iter()
            .take(MAX_ROW_LABELS)
            .enumerate()
            .map(|(i, label)| {
                let name = label.name.clone();
                div()
                    .id(SharedString::from(format!(
                        "panel-github-label-{number}-{i}"
                    )))
                    .test_support()
                    .flex_none()
                    .cursor_pointer()
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(t(L10nKey::GitHubFilterByLabel))
                            .build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        this.github.label = Some(name.clone());
                        this.github.list_scroll.set_offset(Default::default());
                        cx.notify();
                    }))
                    .child(label_chip(label, cx))
            });
        let author = (!item.author.is_empty()).then(|| item.author.clone());
        let age = (item.updated_at > 0).then(|| relative_time(now, item.updated_at));
        // Out of the layout at rest, so the title has the whole row to
        // itself; on hover it takes its room from the title's tail. Built
        // from state rather than a `group_hover` display switch: an element
        // that is `display: none` at layout is never prepainted, and gpui
        // panics when a hover style then asks to paint it.
        //
        // When the row is too narrow for all of it, the author is what gives:
        // capped, then truncated down to nothing, while the labels (they
        // filter on click) and the age keep their width and the title keeps
        // a stub to read.
        let meta = hovered.then(|| {
            h_flex()
                .min_w_0()
                .overflow_hidden()
                .items_center()
                .gap(px(4.))
                .children(labels)
                .children(author.map(|author| {
                    div()
                        .min_w_0()
                        .max_w(px(AUTHOR_MAX_W))
                        .truncate()
                        .text_size(rems(META))
                        .text_color(muted)
                        .child(author)
                }))
                .children(age.map(|age| {
                    div()
                        .flex_none()
                        .text_size(rems(META))
                        .text_color(muted)
                        .child(age)
                }))
        });
        let item_state = item.state;
        let is_pr = item.is_pr;
        let row_title = item.title.clone();
        h_flex()
            .id(SharedString::from(format!("panel-github-item-{number}")))
            .test_support()
            .relative()
            .child(
                self.title_bridge
                    .github_row_probe(slug.clone(), number, false),
            )
            .role(gpui_kit::Role::ListBoxOption)
            .aria_label(format!("#{number} {}", item.title))
            .aria_selected(selected)
            .anchor_scroll(selected.then(|| self.github.list_anchor.clone()))
            .items_center()
            .gap_2()
            .h(rems(ROW_H / 16.))
            .w_full()
            .px(rems(ROW_INSET / 16.))
            .rounded(ROW_FILL_RADIUS)
            .cursor_pointer()
            .when(selected, |r| r.bg(gpui_kit::rgb(sf.selected)))
            .when(!selected, |r| r.hover(|s| s.bg(gpui_kit::rgb(sf.hover))))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(title.clone()).build(window, cx)
            })
            .on_hover(cx.listener(move |this, over: &bool, _window, cx| {
                let next = match (*over, this.github.hovered) {
                    (true, _) => Some(number),
                    (false, Some(n)) if n == number => None,
                    (false, other) => other,
                };
                if next != this.github.hovered {
                    this.github.hovered = next;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                let was_closed = this.document_front().is_none();
                let row_bounds = this.title_bridge.visible_github_row_bounds(&slug, number);
                let query = this.github_query(&slug);
                if let Some(cache) = this.github.lists.get_mut(&query) {
                    cache.selected = Some(number);
                }
                this.github_open_detail(slug.clone(), number, window, cx);
                this.begin_side_panel_open_bridge(
                    crate::ui::title_bridge::TitleBridgeSpec {
                        surface: crate::ui::tab::OverlayTop::Github,
                        source: crate::ui::title_bridge::BridgeSource::Github {
                            slug: slug.clone(),
                            number,
                        },
                        icon: crate::ui::title_bridge::BridgeIcon::Github {
                            state: item_state,
                            is_pr,
                        },
                        label: row_title.clone(),
                        from: row_bounds,
                        was_closed,
                    },
                    window,
                    cx,
                );
            }))
            .child(stack_glyph(
                number,
                state_glyph(item.state, item.is_pr, cx),
                cells,
                cx,
            ))
            .child(
                div()
                    .flex_none()
                    .text_size(rems(META))
                    .font_family(mono)
                    .text_color(muted)
                    .child(format!("#{number}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(rems(TITLE_MIN_W / 16.))
                    .truncate()
                    .text_size(rems(TEXT))
                    .text_color(gpui_kit::rgb(sf.text_resting))
                    .child(item.title.clone()),
            )
            .children(meta)
            .into_any_element()
    }

    /// Whether requests go out signed in. Unknown (still connecting) reads as
    /// signed in, so no sign-in advice flashes up while the token resolves.
    pub(crate) fn github_authenticated(&self) -> bool {
        self.github
            .connection
            .as_ref()
            .is_none_or(|c| c.transport.authenticated())
    }
}

/// A 18px chrome tile, the Info rows' size.
pub(crate) fn github_tile(
    id: &'static str,
    icon: Icon,
    tooltip: &'static str,
    cx: &gpui_kit::App,
) -> Button {
    crate::ui::window_chrome::chrome_tile_sized(
        Button::new(id).icon(icon),
        TILE_SIZE_XS,
        TILE_GLYPH_XS,
        false,
        cx,
    )
    .rounded(px(4.))
    .tooltip(tooltip)
}

fn switch_cell(
    id: (&'static str, usize),
    label: &'static str,
    live: bool,
    cx: &gpui_kit::App,
) -> impl IntoElement + gpui_kit::StatefulInteractiveElement + use<> {
    let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
    h_flex()
        .id(id)
        .test_support()
        .flex_none()
        .items_center()
        .h(px(SWITCH_H))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(rems(TAB_TEXT))
        .whitespace_nowrap()
        .cursor_pointer()
        .when(live, |cell| {
            cell.bg(gpui_kit::rgb(sf.selected))
                .text_color(gpui_kit::rgb(sf.text_selected))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
        })
        .when(!live, |cell| {
            cell.text_color(cx.theme().muted_foreground)
                .hover(|h| h.bg(gpui_kit::rgb(sf.hover)))
        })
        .active(|cell| cell.bg(gpui_kit::rgb(sf.pressed)))
        .child(label)
}

/// The glyph for a state: a distinct *shape* for each (open, closed, not
/// planned, merged, draft), then GitHub's own colour family on top — green
/// open, purple done, red closed-unmerged, grey not planned or draft.
pub(crate) fn state_glyph(state: ItemState, is_pr: bool, cx: &gpui_kit::App) -> AnyElement {
    let theme = cx.theme();
    let purple = gpui_kit::hsla(270. / 360., 0.55, 0.6, 1.);
    let (path, color) = match (state, is_pr) {
        (ItemState::Open, false) => ("icons/github/issue-open.svg", theme.success),
        (ItemState::Closed, false) => ("icons/github/issue-closed.svg", purple),
        (ItemState::NotPlanned, _) => {
            ("icons/github/issue-not-planned.svg", theme.muted_foreground)
        }
        (ItemState::Draft, _) => ("icons/github/pr-draft.svg", theme.muted_foreground),
        (ItemState::Open, true) => ("icons/github/pr-open.svg", theme.success),
        (ItemState::Closed, true) => ("icons/github/pr-closed.svg", theme.danger),
        (ItemState::Merged, _) => ("icons/github/pr-merged.svg", purple),
    };
    gpui_kit::svg()
        .path(path)
        .flex_none()
        .size(rems(GLYPH / 16.))
        .text_color(color)
        .into_any_element()
}

/// A check's glyph: a shape per state, coloured the way the rest of the
/// panel colours success, failure and waiting.
pub(crate) fn check_glyph(state: CheckState, cx: &gpui_kit::App) -> AnyElement {
    let theme = cx.theme();
    let (path, color) = match state {
        CheckState::Passed => ("icons/github/check-passed.svg", theme.success),
        CheckState::Failed => ("icons/github/check-failed.svg", theme.danger),
        CheckState::Pending => ("icons/github/check-pending.svg", theme.warning),
        CheckState::Skipped => ("icons/github/check-skipped.svg", theme.muted_foreground),
    };
    gpui_kit::svg()
        .path(path)
        .flex_none()
        .size(px(GLYPH))
        .text_color(color)
        .into_any_element()
}

pub(crate) fn check_label(state: CheckState) -> &'static str {
    t(match state {
        CheckState::Passed => L10nKey::GitHubCheckPassed,
        CheckState::Failed => L10nKey::GitHubCheckFailed,
        CheckState::Pending => L10nKey::GitHubCheckPending,
        CheckState::Skipped => L10nKey::GitHubCheckSkipped,
    })
}

pub(crate) fn state_label(state: ItemState) -> &'static str {
    t(match state {
        ItemState::Open => L10nKey::GitHubOpen,
        ItemState::Draft => L10nKey::GitHubDraft,
        ItemState::Closed => L10nKey::GitHubClosed,
        ItemState::NotPlanned => L10nKey::GitHubNotPlanned,
        ItemState::Merged => L10nKey::GitHubMerged,
    })
}

/// A label in GitHub's colour: a faint fill of it, and the ink of it pulled
/// toward the theme's foreground so a pale yellow label stays readable.
pub(crate) fn label_chip(label: &Label, cx: &gpui_kit::App) -> AnyElement {
    let theme = cx.theme();
    let (fill, ink) = match label.color {
        Some(rgb) => {
            let c: gpui_kit::Hsla = gpui_kit::rgb(rgb).into();
            let l = if theme.mode.is_dark() {
                c.l.max(0.65)
            } else {
                c.l.min(0.38)
            };
            (c.opacity(0.18), gpui_kit::hsla(c.h, c.s.min(0.8), l, 1.))
        }
        None => (theme.foreground.opacity(0.08), theme.muted_foreground),
    };
    div()
        .flex_none()
        .px(px(6.))
        .py(px(0.5))
        .rounded(px(8.))
        .bg(fill)
        .text_size(rems(META))
        .text_color(ink)
        .whitespace_nowrap()
        .child(label.name.clone())
        .into_any_element()
}

/// What to tell the user about a failed call, and what they can do about it.
pub(crate) fn describe_error(err: &ApiError, authenticated: bool) -> (String, Option<String>) {
    let sign_in = || Some(t(L10nKey::GitHubSignInHint).to_string());
    match err {
        ApiError::NotFound if authenticated => (t(L10nKey::GitHubNotFoundSignedIn).into(), None),
        ApiError::NotFound => (t(L10nKey::GitHubNotFoundSignedOut).into(), sign_in()),
        ApiError::Unauthorized => (t(L10nKey::GitHubUnauthorized).into(), sign_in()),
        ApiError::RateLimited { reset } => {
            let mut hint: Vec<String> = Vec::new();
            if let Some(at) = reset {
                let minutes = ((at - now_unix()).max(0) + 59) / 60;
                hint.push(t_fmt(
                    L10nKey::GitHubRateLimitResetIn,
                    &[("n", &minutes.max(1).to_string())],
                ));
            }
            if !authenticated {
                hint.push(t(L10nKey::GitHubRateLimitSignedOut).to_string());
            }
            (
                t(L10nKey::GitHubRateLimited).into(),
                (!hint.is_empty()).then(|| hint.join(" ")),
            )
        }
        ApiError::Forbidden(msg) => (
            t(L10nKey::GitHubForbidden).into(),
            (!msg.is_empty()).then(|| msg.clone()),
        ),
        ApiError::Network(msg) => (t(L10nKey::GitHubNetworkError).into(), Some(msg.clone())),
        ApiError::Http(code) => (
            t_fmt(L10nKey::GitHubHttpError, &[("code", &code.to_string())]),
            None,
        ),
        ApiError::Decode(_) => (t(L10nKey::GitHubDecodeError).into(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signed_out_rate_limit_says_when_and_how_to_raise_it() {
        lyrel_ui_base::i18n::set_locale("en");
        let reset = now_unix() + 10 * 60;
        let (text, hint) = describe_error(&ApiError::RateLimited { reset: Some(reset) }, false);
        assert_eq!(text, t(L10nKey::GitHubRateLimited));
        let hint = hint.expect("a rate limit explains itself");
        assert!(hint.contains("10 min"), "{hint}");
        assert!(hint.contains("gh auth login"), "{hint}");

        let (_, hint) = describe_error(&ApiError::RateLimited { reset: None }, true);
        assert!(
            hint.is_none(),
            "signed in, with no reset time, there is nothing to add"
        );
    }

    #[test]
    fn a_404_is_explained_by_whether_the_request_was_signed_in() {
        lyrel_ui_base::i18n::set_locale("en");
        let (out, hint) = describe_error(&ApiError::NotFound, false);
        assert_eq!(out, t(L10nKey::GitHubNotFoundSignedOut));
        assert!(hint.unwrap().contains("gh auth login"));
        let (inn, hint) = describe_error(&ApiError::NotFound, true);
        assert_eq!(inn, t(L10nKey::GitHubNotFoundSignedIn));
        assert!(hint.is_none());
        let (_, hint) = describe_error(&ApiError::Unauthorized, true);
        assert!(hint.unwrap().contains("gh auth login"));
    }

    #[test]
    fn every_error_has_something_to_say() {
        lyrel_ui_base::i18n::set_locale("en");
        for err in [
            ApiError::Unauthorized,
            ApiError::NotFound,
            ApiError::RateLimited { reset: None },
            ApiError::Forbidden(String::new()),
            ApiError::Network("dns".into()),
            ApiError::Http(502),
            ApiError::Decode("eof".into()),
        ] {
            let (text, _) = describe_error(&err, true);
            assert!(!text.is_empty(), "{err:?}");
        }
        assert!(describe_error(&ApiError::Http(502), true).0.contains("502"));
    }
}

/// The tab end to end against a real repository and a fixture transport: the
/// remote is read through the host, the list and a detail are fetched, and
/// nothing reaches the network.
#[cfg(test)]
mod gpui_tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use lyrel_core::core::config::RightPanelTab;
    use lyrel_insights::github::{ApiError, Kind, Reply, Transport};

    use crate::daemon::protocol::DaemonMsg;
    use crate::ui::app::{LyrelApp, test_window};
    use crate::ui::github::Connection;

    struct Fake {
        asked: Mutex<Vec<String>>,
    }

    /// The shared `acme/widgets` fixture: one issue, one pull request with
    /// one changed file. `Fake` answers immediately; `LatchedFake` holds the
    /// item endpoints back so a response can be made to land late on purpose.
    fn fake_reply(path: &str) -> Result<Reply, ApiError> {
        let body = if path.starts_with("/repos/acme/widgets/issues?") {
            r#"[{"number": 7, "title": "Widgets wobble", "state": "open",
                 "user": {"login": "ada"}, "labels": [{"name": "bug", "color": "d73a4a"}],
                 "comments": 1, "created_at": "2026-09-01T10:00:00Z",
                 "updated_at": "2026-09-02T10:00:00Z",
                 "html_url": "https://github.com/acme/widgets/issues/7"},
                {"number": 8, "title": "A pull request", "state": "open",
                 "pull_request": {"merged_at": null},
                 "created_at": "2026-09-01T10:00:00Z", "updated_at": "2026-09-02T10:00:00Z",
                 "html_url": "https://github.com/acme/widgets/pull/8"}]"#
        } else if path.starts_with("/repos/acme/widgets/pulls?") {
            r#"[{"number": 8, "title": "A pull request", "state": "open",
                 "head": {"ref": "feature", "sha": "c0ffee42"}, "base": {"ref": "main"},
                 "created_at": "2026-09-01T10:00:00Z", "updated_at": "2026-09-02T10:00:00Z",
                 "html_url": "https://github.com/acme/widgets/pull/8"}]"#
        } else if path == "/repos/acme/widgets/issues/7" {
            r#"{"number": 7, "title": "Widgets wobble", "state": "open",
                "user": {"login": "ada"}, "labels": [], "comments": 1,
                "created_at": "2026-09-01T10:00:00Z", "updated_at": "2026-09-02T10:00:00Z",
                "html_url": "https://github.com/acme/widgets/issues/7",
                "body": "They **wobble**. ![shot](https://example.com/x.png)"}"#
        } else if path.starts_with("/repos/acme/widgets/issues/7/comments") {
            r#"[{"id": 1, "user": {"login": "bob"}, "body": "Seen it too.",
                 "created_at": "2026-09-02T10:00:00Z", "html_url": "https://x/1"}]"#
        } else if path == "/repos/acme/widgets/issues/8" {
            r#"{"number": 8, "title": "A pull request", "state": "open",
                "user": {"login": "ada"}, "labels": [],
                "created_at": "2026-09-01T10:00:00Z", "updated_at": "2026-09-02T10:00:00Z",
                "html_url": "https://github.com/acme/widgets/pull/8",
                "pull_request": {}, "body": "Reads better with the patch."}"#
        } else if path.starts_with("/repos/acme/widgets/issues/8/comments") {
            "[]"
        } else if path == "/repos/acme/widgets/pulls/8" {
            r#"{"number": 8, "title": "A pull request", "state": "open",
                "user": {"login": "ada"}, "mergeable_state": "clean",
                "head": {"ref": "feature", "sha": "c0ffee42"},
                "base": {"ref": "main"}}"#
        } else if path.starts_with("/repos/acme/widgets/pulls/8/reviews") {
            "[]"
        } else if path.starts_with("/repos/acme/widgets/pulls/8/files") {
            r#"[{"filename": "src/lib.rs", "status": "modified",
                 "additions": 1, "deletions": 0,
                 "patch": "@@ -1,2 +1,3 @@\n one\n+pr_supplied_marker\n two"}]"#
        } else if path.starts_with("/repos/acme/widgets/commits/c0ffee42/status")
            || path.starts_with("/repos/acme/widgets/commits/c0ffee42/check-runs")
        {
            r#"{"total_count": 0, "statuses": [], "check_runs": []}"#
        } else {
            return Err(ApiError::NotFound);
        };
        Ok(Reply {
            body: body.as_bytes().to_vec(),
            has_next: false,
        })
    }

    impl Transport for Fake {
        fn get(&self, path: &str) -> Result<Reply, ApiError> {
            self.asked.lock().unwrap().push(path.to_string());
            fake_reply(path)
        }

        fn authenticated(&self) -> bool {
            false
        }
    }

    /// The same fixture with the item endpoints held behind a latch, so a
    /// test can open one item, open another, and only then let the first
    /// answer land — the late response an admission rule must reject.
    struct LatchedFake {
        asked: Mutex<Vec<String>>,
        latch: (Mutex<bool>, std::sync::Condvar),
    }

    impl LatchedFake {
        fn new() -> Self {
            Self {
                asked: Mutex::new(Vec::new()),
                latch: (Mutex::new(false), std::sync::Condvar::new()),
            }
        }

        fn release(&self) {
            *self.latch.0.lock().unwrap() = true;
            self.latch.1.notify_all();
        }
    }

    impl Transport for LatchedFake {
        fn get(&self, path: &str) -> Result<Reply, ApiError> {
            self.asked.lock().unwrap().push(path.to_string());
            let waits = path == "/repos/acme/widgets/issues/7"
                || path == "/repos/acme/widgets/issues/8"
                || path == "/repos/acme/widgets/pulls/8";
            if waits {
                let mut open = self.latch.0.lock().unwrap();
                while !*open {
                    open = self.latch.1.wait(open).unwrap();
                }
            }
            fake_reply(path)
        }

        fn authenticated(&self) -> bool {
            false
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyrel-gh-{name}-{}", std::process::id()));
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

    fn wait_for_remotes_idle(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            });
            vcx.background_executor.run_until_parked();
            let ready = app.read_with(vcx, |app, cx| {
                let scm = cx.try_global::<crate::ui::scm::data::ScmData>();
                !app.github
                    .remotes
                    .values()
                    .any(|r| matches!(r, crate::ui::github::RemoteLookup::Loading { .. }))
                    && app.github.remotes.iter().all(|(repo, r)| {
                        matches!(
                            r,
                            crate::ui::github::RemoteLookup::Ready { epoch, .. }
                                if scm.is_none_or(|s| *epoch == s.epoch(repo.host, &repo.root))
                        )
                    })
            });
            if ready {
                vcx.update(|window, cx| window.render_frame(cx));
                let still_ready = app.read_with(vcx, |app, _| {
                    !app.github
                        .remotes
                        .values()
                        .any(|r| matches!(r, crate::ui::github::RemoteLookup::Loading { .. }))
                });
                if still_ready {
                    return;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "GitHub remotes reload did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn settle(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        what: &str,
        until: impl Fn(&LyrelApp) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            app.update_in(vcx, |_, _, cx| cx.notify());
            vcx.background_executor.run_until_parked();
            if app.update_in(vcx, |app, _, _| until(app)) {
                vcx.update(|window, cx| window.render_frame(cx));
                vcx.executor()
                    .advance_clock(std::time::Duration::from_millis(
                        crate::ui::panel_slide::PANEL_SLIDE_MS + 40,
                    ));
                vcx.run_until_parked();
                wait_for_remotes_idle(app, vcx);
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "never settled: {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn wait_for_remotes(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        root: &Path,
        expected: Option<&str>,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            vcx.run_until_parked();
            let ready = app.read_with(vcx, |app, _| {
                app.github.remotes.iter().any(|(repo, lookup)| {
                    repo.root == root
                        && matches!(lookup, crate::ui::github::RemoteLookup::Ready { list, .. }
                            if list.first().map(|remote| remote.slug.full()).as_deref() == expected)
                })
            });
            if ready {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "GitHub did not follow remote change to {expected:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[gpui_kit::test]
    fn github_alone_follows_remote_changes_without_shell_marks(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let root = lyrel_core::core::path_spelling::local_spelling_buf(
            std::fs::canonicalize(temp.path()).unwrap(),
        );
        git(&root, &["init", "--quiet"]);
        let (app, mut vcx, mut pane) = test_window::harness_with_pane(cx);
        let transport: Arc<dyn Transport> = Arc::new(Fake {
            asked: Mutex::new(Vec::new()),
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.github.connector = Some(Arc::new(move || Connection {
                transport: transport.clone(),
            }));
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::GitHub;
            cx.notify();
        });
        DaemonMsg::Cwd(root.clone()).encode(&mut pane).unwrap();
        wait_for_remotes(&app, &mut vcx, &root, None);

        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/widgets.git",
            ],
        );
        wait_for_remotes(&app, &mut vcx, &root, Some("acme/widgets"));
        git(
            &root,
            &[
                "remote",
                "set-url",
                "origin",
                "git@github.com:acme/gadgets.git",
            ],
        );
        wait_for_remotes(&app, &mut vcx, &root, Some("acme/gadgets"));
        git(&root, &["remote", "remove", "origin"]);
        wait_for_remotes(&app, &mut vcx, &root, None);
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("panel-github-refresh-empty").visible());
            window.click("panel-github-refresh-empty", cx);
        });
        wait_for_remotes(&app, &mut vcx, &root, None);

        test_window::quiesce(&mut vcx, Some(&root));
        crate::ui::app::render_probe::arm(200);
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(9));
        vcx.run_until_parked();
        assert_eq!(crate::ui::app::render_probe::draws(), 0);

        app.read_with(&vcx, |app, cx| {
            assert!(app.scm.pane_repo().is_none(), "Changes was never opened");
            assert!(
                cx.global::<crate::ui::scm::data::ScmData>()
                    .status_for(lyrel_ui_base::host_ops::HostId::LOCAL, &root)
                    .is_none(),
                "GitHub metadata must not trigger a full working-tree status read"
            );
        });
    }

    #[gpui_kit::test]
    fn the_tab_lists_and_opens_an_issue_without_touching_the_network(cx: &mut TestAppContext) {
        let root = scratch("list");
        git(&root, &["init", "--quiet"]);
        std::fs::create_dir(root.join(".git/fixture-no-hooks")).unwrap();
        git(
            &root,
            &[
                "config",
                "--local",
                "core.hooksPath",
                ".git/fixture-no-hooks",
            ],
        );
        // No branch to pin: this test is about issue-list and detail requests.
        // An unborn branch still has a symbolic HEAD and can start a separate
        // PR lookup after the issue detail has already loaded.
        git(
            &root,
            &[
                "-c",
                "user.name=GitHub Test",
                "-c",
                "user.email=github-test@lyrel.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "--quiet",
                "-m",
                "fixture",
            ],
        );
        git(&root, &["checkout", "--quiet", "--detach", "HEAD"]);
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:someone/widgets.git",
            ],
        );
        git(
            &root,
            &[
                "remote",
                "add",
                "upstream",
                "https://github.com/acme/widgets",
            ],
        );

        let fake = Arc::new(Fake {
            asked: Mutex::new(Vec::new()),
        });
        let (app, mut vcx, mut pane) = test_window::harness_with_pane(cx);
        let transport: Arc<dyn Transport> = fake.clone();
        app.update_in(&mut vcx, |app, _, cx| {
            app.github.connector = Some(Arc::new(move || Connection {
                transport: transport.clone(),
            }));
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::GitHub;
            cx.notify();
        });
        DaemonMsg::Cwd(root.clone())
            .encode(&mut pane)
            .expect("the pane's socket takes the cwd");

        // A fork setup: upstream wins over origin.
        settle(&app, &mut vcx, "the issue list", |app| {
            app.github
                .lists
                .iter()
                .any(|(q, l)| q.slug.full() == "acme/widgets" && q.kind == Kind::Issues && l.loaded)
        });
        let numbers: Vec<u64> = app.update_in(&mut vcx, |app, _, _| {
            let (_, list) = app.github.lists.iter().next().unwrap();
            list.items.iter().map(|i| i.number).collect()
        });
        assert_eq!(numbers, vec![7], "the pull request is not an issue");

        let slug = app.update_in(&mut vcx, |app, window, cx| {
            let slug = app.github.lists.keys().next().unwrap().slug.clone();
            app.github_open_detail(slug.clone(), 7, window, cx);
            slug
        });
        settle(&app, &mut vcx, "the detail", |app| {
            app.github
                .details
                .get(&(slug.clone(), 7))
                .is_some_and(|d| d.detail.is_some())
        });
        let comments = app.update_in(&mut vcx, |app, _, _| {
            app.github.details[&(slug.clone(), 7)]
                .detail
                .as_ref()
                .unwrap()
                .comments
                .len()
        });
        assert_eq!(comments, 1);

        let asked = fake.asked.lock().unwrap().clone();
        assert!(
            asked.iter().all(|p| p.starts_with("/repos/acme/widgets/")),
            "{asked:?}"
        );
        // Settled: nothing is asked for again frame after frame.
        let before = asked.len();
        for _ in 0..5 {
            app.update_in(&mut vcx, |_, _, cx| cx.notify());
            vcx.background_executor.run_until_parked();
        }
        assert_eq!(fake.asked.lock().unwrap().len(), before);

        test_window::quiesce(&mut vcx, Some(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A signed-in fake with one pull request on the pane's branch, whose one
    /// check is running until `done` is set.
    struct PullFake {
        asked: Mutex<Vec<String>>,
        done: std::sync::atomic::AtomicBool,
    }

    impl Transport for PullFake {
        fn get(&self, path: &str) -> Result<Reply, ApiError> {
            self.asked.lock().unwrap().push(path.to_string());
            let done = self.done.load(std::sync::atomic::Ordering::SeqCst);
            let body =
                if path.starts_with("/repos/acme/widgets/pulls?state=all&head=acme%3Afeat%2Fx&") {
                    r#"[{"number": 31, "title": "Handle empty summaries", "state": "open",
                     "head": {"ref": "feat/x", "sha": "abc"}, "base": {"ref": "main"}}]"#
                } else if path.starts_with("/repos/acme/widgets/issues?") {
                    "[]"
                } else if path == "/repos/acme/widgets/issues/31" {
                    r#"{"number": 31, "title": "Handle empty summaries", "state": "open",
                    "user": {"login": "ada"}, "pull_request": {"merged_at": null}}"#
                } else if path.starts_with("/repos/acme/widgets/issues/31/comments")
                    || path.starts_with("/repos/acme/widgets/pulls/31/files")
                {
                    "[]"
                } else if path == "/repos/acme/widgets/pulls/31" {
                    r#"{"number": 31, "title": "Handle empty summaries", "state": "open",
                    "user": {"login": "ada"}, "mergeable_state": "blocked",
                    "head": {"ref": "feat/x", "sha": "abc"}, "base": {"ref": "main"},
                    "requested_reviewers": [{"login": "jonas"}]}"#
                } else if path.starts_with("/repos/acme/widgets/pulls/31/reviews") {
                    r#"[{"user": {"login": "mara"}, "state": "APPROVED"}]"#
                } else if path.starts_with("/repos/acme/widgets/commits/abc/check-runs") {
                    if done {
                        r#"{"total_count": 1, "check_runs": [{"name": "test",
                        "status": "completed", "conclusion": "success"}]}"#
                    } else {
                        r#"{"total_count": 1, "check_runs": [{"name": "test",
                        "status": "in_progress"}]}"#
                    }
                } else if path.starts_with("/repos/acme/widgets/commits/abc/status") {
                    r#"{"total_count": 0, "statuses": []}"#
                } else {
                    return Err(ApiError::NotFound);
                };
            Ok(Reply {
                body: body.as_bytes().to_vec(),
                has_next: false,
            })
        }

        fn authenticated(&self) -> bool {
            true
        }
    }

    #[gpui_kit::test]
    fn the_branchs_pull_request_is_pinned_and_its_running_checks_polled(cx: &mut TestAppContext) {
        use lyrel_insights::github::CheckState;

        let root = scratch("branch-pull");
        git(&root, &["init", "--quiet", "-b", "feat/x"]);
        git(
            &root,
            &["remote", "add", "origin", "https://github.com/acme/widgets"],
        );

        let fake = Arc::new(PullFake {
            asked: Mutex::new(Vec::new()),
            done: std::sync::atomic::AtomicBool::new(false),
        });
        let (app, mut vcx, mut pane) = test_window::harness_with_pane(cx);
        let transport: Arc<dyn Transport> = fake.clone();
        app.update_in(&mut vcx, |app, _, cx| {
            app.github.connector = Some(Arc::new(move || Connection {
                transport: transport.clone(),
            }));
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::GitHub;
            cx.notify();
        });
        DaemonMsg::Cwd(root.clone())
            .encode(&mut pane)
            .expect("the pane's socket takes the cwd");

        settle(&app, &mut vcx, "the branch's pull request", |app| {
            app.github
                .branch_pulls
                .values()
                .any(|p| p.item.as_ref().is_some_and(|i| i.number == 31))
        });

        let slug = app.update_in(&mut vcx, |app, window, cx| {
            let slug = app.github.branch_pulls.keys().next().unwrap().slug.clone();
            app.github_open_detail(slug.clone(), 31, window, cx);
            slug
        });
        let key = (slug.clone(), 31);
        let checks = |app: &LyrelApp| {
            app.github
                .details
                .get(&key)
                .and_then(|d| d.detail.as_ref())
                .and_then(|d| d.checks.clone())
        };
        settle(&app, &mut vcx, "the detail with its checks", |app| {
            checks(app).is_some()
        });
        let reviewers = app.update_in(&mut vcx, |app, _, _| {
            app.github.details[&key]
                .detail
                .as_ref()
                .unwrap()
                .reviewers
                .clone()
                .unwrap()
        });
        assert_eq!(reviewers.len(), 2, "one approval, one request");
        assert_eq!(
            app.update_in(&mut vcx, |app, _, _| checks(app).unwrap().rollup()),
            Some(CheckState::Pending)
        );

        let reads_of_pull = || {
            fake.asked
                .lock()
                .unwrap()
                .iter()
                .filter(|p| *p == "/repos/acme/widgets/pulls/31")
                .count()
        };
        assert_eq!(reads_of_pull(), 1);

        fake.done.store(true, std::sync::atomic::Ordering::SeqCst);
        vcx.executor()
            .advance_clock(crate::ui::github::CHECKS_POLL + std::time::Duration::from_secs(1));
        settle(&app, &mut vcx, "the poll's verdict", |app| {
            checks(app).and_then(|c| c.rollup()) == Some(CheckState::Passed)
        });
        // With every verdict in, the detail is read again for the merge state.
        settle(&app, &mut vcx, "the detail read again", |_| {
            reads_of_pull() >= 2
        });

        test_window::quiesce(&mut vcx, Some(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    struct StackFake {
        pulls: Mutex<Vec<serde_json::Value>>,
    }

    impl Transport for StackFake {
        fn get(&self, path: &str) -> Result<Reply, ApiError> {
            let body = if path.starts_with("/repos/acme/widgets/pulls?state=all") {
                serde_json::json!([])
            } else if path.starts_with("/repos/acme/widgets/pulls?")
                || path.starts_with("/repos/acme/widgets/issues?")
            {
                serde_json::json!(*self.pulls.lock().unwrap())
            } else if path.ends_with("/comments")
                || path.ends_with("/files")
                || path.ends_with("/reviews")
                || path.contains("/comments?")
                || path.contains("/files?")
                || path.contains("/reviews?")
            {
                serde_json::json!([])
            } else if let Some(number) = path.rsplit('/').next().and_then(|n| n.parse::<u64>().ok())
            {
                let mut item = self
                    .pulls
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|p| p["number"].as_u64() == Some(number))
                    .cloned()
                    .ok_or(ApiError::NotFound)?;
                item["body"] = serde_json::json!("Controlled stacked PR fixture");
                item
            } else {
                return Err(ApiError::NotFound);
            };
            Ok(Reply {
                body: serde_json::to_vec(&body).unwrap(),
                has_next: false,
            })
        }

        fn authenticated(&self) -> bool {
            false
        }
    }

    fn stack_pull(number: u64, head: &str, base: &str, repository: &str) -> serde_json::Value {
        serde_json::json!({
            "number": number, "title": format!("Pull {number}"), "state": "open",
            "head": {"ref": head, "repo": {"full_name": repository}},
            "base": {"ref": base, "repo": {"full_name": "acme/widgets"}},
            "pull_request": {},
            "labels": [{"name": "stack"}],
            "html_url": format!("https://github.com/acme/widgets/pull/{number}")
        })
    }

    fn stack_panel(
        cx: &mut TestAppContext,
        fake: Arc<StackFake>,
    ) -> (
        tempfile::TempDir,
        PathBuf,
        Entity<LyrelApp>,
        VisualTestContext,
        crate::daemon::transport::Stream,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = lyrel_core::core::path_spelling::local_spelling_buf(
            std::fs::canonicalize(temp.path()).unwrap(),
        );
        git(&root, &["init", "--quiet"]);
        git(
            &root,
            &["remote", "add", "origin", "https://github.com/acme/widgets"],
        );
        let (app, mut vcx, mut pane) = test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, _, cx| {
            app.github.connector = Some(Arc::new(move || Connection {
                transport: fake.clone(),
            }));
            app.github.kind = Kind::Pulls;
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::GitHub;
            cx.notify();
        });
        DaemonMsg::Cwd(root.clone()).encode(&mut pane).unwrap();
        settle(&app, &mut vcx, "stack pull list", |app| {
            app.github
                .lists
                .iter()
                .any(|(q, l)| q.kind == Kind::Pulls && l.loaded)
        });
        (temp, root, app, vcx, pane)
    }

    #[gpui_kit::test]
    fn stacked_pull_rows_group_above_their_base_in_the_production_panel(cx: &mut TestAppContext) {
        let fake = Arc::new(StackFake {
            pulls: Mutex::new(vec![
                stack_pull(1, "a", "main", "acme/widgets"),
                stack_pull(9, "solo", "main", "acme/widgets"),
                stack_pull(3, "c", "b", "acme/widgets"),
                stack_pull(2, "b", "a", "acme/widgets"),
            ]),
        });
        let (_temp, root, _app, mut vcx, _pane) = stack_panel(cx, fake);
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let y = |n| window.find(format!("panel-github-item-{n}")).bounds().top();
            assert!(
                y(3) < y(2) && y(2) < y(1) && y(1) < y(9),
                "stack must be contiguous and top-first, before the unrelated row"
            );
        });
        test_window::quiesce(&mut vcx, Some(&root));
    }

    include!("github/native_stack_test.rs");
    include!("github/stack_consumer_tests.rs");
    include!("github/detail_document_tests.rs");
}
