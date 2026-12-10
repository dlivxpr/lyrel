//! Host-routed File Tree panel for local and remote Next workspaces.
//!
//! All filesystem inspection and mutations run through [`SharedHost`]
//! (`LocalHost`, `RemoteHost`, or `SftpHost`) — never `std::fs` directly.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use lyrel_foundation::host::{Entry, SharedHost};
use lyrel_ui_base::i18n::{L10nKey, t};

/// Callback invoked when the user clicks a file entry to open it in the
/// workspace (`Code`, `Document`, `Markdown`, or HTML preview `Webview`).
pub(crate) type OpenFileHandler = Arc<dyn Fn(PathBuf, &mut Window, &mut App) + Send + Sync>;
pub(crate) type InsertPathHandler = Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>;
pub(crate) type ToggleContentSearchHandler = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

#[derive(Clone, Debug)]
struct VisibleRow {
    path: PathBuf,
    name: String,
    depth: usize,
    is_dir: bool,
    ignored: bool,
    expanded: bool,
}

/// Interactive File Tree panel bound to one workspace [`SharedHost`].
pub(crate) struct FileTreePanel {
    host: SharedHost,
    root: PathBuf,
    expanded: BTreeSet<PathBuf>,
    rows: Vec<VisibleRow>,
    selected: Option<PathBuf>,
    selected_set: BTreeSet<PathBuf>,
    clipboard_entries: Vec<(PathBuf, bool)>,
    git_status: BTreeMap<String, char>,
    show_hidden: bool,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
    root_expanded: bool,
    filter_input: Entity<InputState>,
    new_entry_input: Entity<InputState>,
    creating_kind: Option<CreateKind>,
    status_message: Option<String>,
    on_open_file: Option<OpenFileHandler>,
    on_insert_path: Option<InsertPathHandler>,
    on_toggle_search: Option<ToggleContentSearchHandler>,
    _filter_sub: Subscription,
    _new_entry_sub: Subscription,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CreateKind {
    File,
    Folder,
    Rename(PathBuf),
}

impl FileTreePanel {
    pub(crate) fn new(
        host: SharedHost,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SearchFiles)));
        let new_entry_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SearchFiles)));
        let filter_sub = cx.subscribe(&filter_input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.refresh(cx);
            }
        });
        let new_entry_sub = cx.subscribe_in(
            &new_entry_input,
            window,
            |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().trim().to_string();
                    this.commit_create(&name, window, cx);
                }
            },
        );

        let mut panel = Self {
            host,
            root,
            expanded: BTreeSet::new(),
            rows: Vec::new(),
            selected: None,
            selected_set: BTreeSet::new(),
            clipboard_entries: Vec::new(),
            git_status: BTreeMap::new(),
            show_hidden: false,
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            root_expanded: true,
            filter_input,
            new_entry_input,
            creating_kind: None,
            status_message: None,
            on_open_file: None,
            on_insert_path: None,
            on_toggle_search: None,
            _filter_sub: filter_sub,
            _new_entry_sub: new_entry_sub,
        };
        panel.rebuild_rows("");
        panel
    }

    pub(crate) fn set_open_file_handler(&mut self, handler: OpenFileHandler) {
        self.on_open_file = Some(handler);
    }

    pub(crate) fn set_insert_path_handler(&mut self, handler: InsertPathHandler) {
        self.on_insert_path = Some(handler);
    }

    pub(crate) fn set_toggle_search_handler(&mut self, handler: ToggleContentSearchHandler) {
        self.on_toggle_search = Some(handler);
    }

    pub(crate) fn set_git_status_map(
        &mut self,
        status: BTreeMap<String, char>,
        cx: &mut Context<Self>,
    ) {
        if self.git_status != status {
            self.git_status = status;
            cx.notify();
        }
    }

    fn git_badge_for(&self, path: &Path, is_dir: bool) -> Option<char> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let rel_slash = rel.to_string_lossy().replace('\\', "/");
        if !is_dir {
            return self.git_status.get(&rel_slash).copied();
        }
        let prefix = format!("{rel_slash}/");
        let mut found = None;
        for (k, &st) in &self.git_status {
            if k.starts_with(&prefix) {
                if st == 'U' || st == 'M' {
                    return Some(st);
                }
                found = Some(st);
            }
        }
        found
    }

    fn copy_or_cut_selection(&mut self, anchor: PathBuf, is_cut: bool, cx: &mut Context<Self>) {
        let targets: Vec<PathBuf> =
            if self.selected_set.contains(&anchor) && !self.selected_set.is_empty() {
                self.selected_set.iter().cloned().collect()
            } else {
                vec![anchor]
            };
        self.clipboard_entries = targets.into_iter().map(|p| (p, is_cut)).collect();
        cx.notify();
    }

    fn paste_into_dir(&mut self, dest_dir: PathBuf, cx: &mut Context<Self>) {
        if self.clipboard_entries.is_empty() {
            return;
        }
        let entries = self.clipboard_entries.clone();
        let host = self.host.clone();
        let mut had_cut = false;
        for (src, is_cut) in entries {
            let Some(fname) = src.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let mut dst = host.join(&dest_dir, fname);
            if dst == src {
                let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or(fname);
                let ext = src.extension().and_then(|e| e.to_str());
                let copy_name = match ext {
                    Some(e) => format!("{stem} copy.{e}"),
                    None => format!("{stem} copy"),
                };
                dst = host.join(&dest_dir, &copy_name);
            }
            let h = host.clone();
            let src_c = src.clone();
            let dst_c = dst.clone();
            let _ = crate::ui::off_ui_thread(move || -> std::io::Result<()> {
                if is_cut {
                    h.rename(&src_c, &dst_c)
                } else {
                    let bytes = h.read_file(&src_c, 32 * 1024 * 1024)?;
                    h.write_file(&dst_c, &bytes).map(|_| ())
                }
            });
            if is_cut {
                had_cut = true;
            }
        }
        if had_cut {
            self.clipboard_entries.clear();
        }
        self.expanded.insert(dest_dir);
        self.refresh(cx);
    }

    fn duplicate_file(&mut self, src: PathBuf, cx: &mut Context<Self>) {
        let Some(parent) = src.parent().map(Path::to_path_buf) else {
            return;
        };
        let Some(fname) = src.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or(fname);
        let ext = src.extension().and_then(|e| e.to_str());
        let dup_name = match ext {
            Some(e) => format!("{stem} copy.{e}"),
            None => format!("{stem} copy"),
        };
        let dst = self.host.join(&parent, &dup_name);
        let host = self.host.clone();
        if crate::ui::off_ui_thread(move || -> std::io::Result<()> {
            let bytes = host.read_file(&src, 32 * 1024 * 1024)?;
            host.write_file(&dst, &bytes).map(|_| ())
        })
        .is_ok()
        {
            self.refresh(cx);
        }
    }

    pub(crate) fn set_host(&mut self, host: SharedHost, cx: &mut Context<Self>) {
        self.host = host;
        self.refresh(cx);
    }

    pub(crate) fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.root != root {
            self.root = root;
            self.expanded.clear();
            self.selected = None;
            self.refresh(cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn visible_paths(&self) -> Vec<PathBuf> {
        self.rows.iter().map(|r| r.path.clone()).collect()
    }

    pub(crate) fn toggle_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.expanded.remove(&dir) {
            self.expanded.insert(dir);
        }
        self.refresh(cx);
    }

    pub(crate) fn create_file(
        &mut self,
        rel_name: &str,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let base = self.target_parent_dir();
        let target = self.host.join(&base, rel_name);
        let host = self.host.clone();
        crate::ui::off_ui_thread(|| host.create_file_new(&target))?;
        self.status_message = Some(format!("Created {rel_name}"));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn create_dir(
        &mut self,
        rel_name: &str,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let base = self.target_parent_dir();
        let target = self.host.join(&base, rel_name);
        let host = self.host.clone();
        crate::ui::off_ui_thread(|| host.create_dir(&target, true))?;
        self.expanded.insert(target);
        self.status_message = Some(format!("Created folder {rel_name}"));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn remove_selected(&mut self, cx: &mut Context<Self>) -> std::io::Result<()> {
        let Some(path) = self.selected.clone() else {
            return Ok(());
        };
        let host = self.host.clone();
        crate::ui::off_ui_thread(|| {
            let is_dir = host.stat(&path).is_ok_and(|m| m.is_dir);
            host.remove(&path, is_dir)
        })?;
        self.selected = None;
        self.status_message = Some(format!("Removed {}", path.display()));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter_input.read(cx).value().trim().to_string();
        self.rebuild_rows(&filter);
        cx.notify();
    }

    fn target_parent_dir(&self) -> PathBuf {
        if let Some(sel) = &self.selected {
            if self.rows.iter().any(|r| r.path == *sel && r.is_dir) {
                return sel.clone();
            }
            if let Some(parent) = sel.parent() {
                return parent.to_path_buf();
            }
        }
        self.root.clone()
    }

    fn commit_create(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.creating_kind.take() else {
            return;
        };
        if !name.is_empty() {
            let res = match kind {
                CreateKind::File => self.create_file(name, cx),
                CreateKind::Folder => self.create_dir(name, cx),
                CreateKind::Rename(old_path) => {
                    let parent = old_path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| self.root.clone());
                    let new_path = self.host.join(&parent, name);
                    let host = self.host.clone();
                    let out = crate::ui::off_ui_thread(|| host.rename(&old_path, &new_path));
                    if out.is_ok() {
                        self.selected = Some(new_path);
                        self.refresh(cx);
                    }
                    out
                }
            };
            if let Err(err) = res {
                self.status_message = Some(format!("Error: {err}"));
            }
        }
        self.new_entry_input.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        cx.notify();
    }

    fn name_matches_filter(&self, name: &str, filter: &str) -> bool {
        if filter.is_empty() {
            return true;
        }
        if self.use_regex {
            let (hay, pat) = if self.case_sensitive {
                (name.to_string(), filter.to_string())
            } else {
                (name.to_ascii_lowercase(), filter.to_ascii_lowercase())
            };
            // Lightweight wildcard/anchor matcher (`^`, `$`, `.*`, `*`, `?`) without pulling regex crate.
            let stripped = pat.trim_start_matches('^').trim_end_matches('$');
            let parts: Vec<&str> = stripped
                .split(".*")
                .flat_map(|p| p.split('*'))
                .filter(|p| !p.is_empty())
                .collect();
            if parts.is_empty() {
                return true;
            }
            let mut cursor = 0usize;
            for part in parts {
                if let Some(pos) = hay[cursor..].find(part) {
                    cursor += pos + part.len();
                } else {
                    return false;
                }
            }
            return true;
        }
        if self.whole_word {
            let (hay, needle) = if self.case_sensitive {
                (name.to_string(), filter.to_string())
            } else {
                (name.to_ascii_lowercase(), filter.to_ascii_lowercase())
            };
            return hay
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|tok| tok == needle);
        }
        if self.case_sensitive {
            name.contains(filter)
        } else {
            name.to_ascii_lowercase()
                .contains(&filter.to_ascii_lowercase())
        }
    }

    fn rebuild_rows(&mut self, filter: &str) {
        self.rows.clear();
        let root = self.root.clone();
        self.walk_dir(&root, 0, filter);
    }

    fn walk_dir(&mut self, dir: &Path, depth: usize, filter: &str) {
        if depth > 12 || self.rows.len() >= 1000 {
            return;
        }
        let host = self.host.clone();
        let root = self.root.clone();
        let Ok(mut entries) = crate::ui::off_ui_thread(|| host.read_dir(dir, Some(&root))) else {
            return;
        };
        entries.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });
        for Entry {
            name,
            is_dir,
            ignored,
            ..
        } in entries
        {
            if !self.show_hidden && name.starts_with('.') {
                continue;
            }
            let full = self.host.join(dir, &name);
            let expanded = is_dir && self.expanded.contains(&full);
            let matches_filter = self.name_matches_filter(&name, filter);
            if matches_filter || expanded {
                self.rows.push(VisibleRow {
                    path: full.clone(),
                    name,
                    depth,
                    is_dir,
                    ignored,
                    expanded,
                });
            }
            if expanded {
                self.walk_dir(&full, depth + 1, filter);
            }
        }
    }
}

impl Render for FileTreePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hover_bg = cx
            .try_global::<lyrel_ui_base::presets::Surfaces>()
            .map(|s| gpui_kit::Hsla::from(gpui_kit::rgb(s.sidebar.hover)))
            .unwrap_or(theme.list_hover);
        let selected_bg = theme.sidebar_accent;
        let muted_fg = theme.muted_foreground;
        let fg = theme.foreground;

        let toggle_pill = |id: &'static str, label: &'static str, active: bool| {
            h_flex()
                .id(id)
                .h(px(24.))
                .px(px(5.))
                .rounded(px(5.))
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .cursor_pointer()
                .when(active, |d| d.bg(selected_bg).text_color(fg))
                .when(!active, |d| {
                    d.text_color(muted_fg)
                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                })
                .child(label)
        };

        let search_row = h_flex()
            .w_full()
            .px(px(8.))
            .pt(px(6.))
            .pb(px(4.))
            .gap(px(4.))
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .px(px(8.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(6.))
                    .bg(theme.muted.opacity(0.6))
                    .child(
                        Icon::empty()
                            .path("icons/search.svg")
                            .size(px(13.))
                            .text_color(muted_fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.filter_input).appearance(false)),
                    ),
            )
            .child(
                toggle_pill("file-tree-case", "Aa", self.case_sensitive).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.case_sensitive = !this.case_sensitive;
                        this.refresh(cx);
                    },
                )),
            )
            .child(
                toggle_pill("file-tree-word", "ab", self.whole_word).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.whole_word = !this.whole_word;
                        this.refresh(cx);
                    },
                )),
            )
            .child(
                toggle_pill("file-tree-regex", ".*", self.use_regex).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.use_regex = !this.use_regex;
                        this.refresh(cx);
                    },
                )),
            );

        let root_name = self
            .root
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.root.display().to_string());
        let root_selected = self.selected.is_none() || self.selected.as_ref() == Some(&self.root);

        let mut list = v_flex()
            .id("file-tree-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(6.))
            .py(px(2.))
            .gap(px(1.))
            .child(
                h_flex()
                    .id("file-tree-root-row")
                    .h(px(26.))
                    .px(px(6.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(root_selected, |d| d.bg(selected_bg))
                    .when(!root_selected, |d| d.hover(move |s| s.bg(hover_bg)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.root_expanded = !this.root_expanded;
                            this.selected = Some(this.root.clone());
                            cx.notify();
                        }),
                    )
                    .child({
                        let root_disc = crate::ui::tree_disclosure::sample(
                            format!("file-tree-root:{}", self.root.display()),
                            self.root_expanded,
                            self.rows.len(),
                            window,
                            cx,
                        );
                        crate::ui::tree_disclosure::chevron(root_disc.progress, px(12.), muted_fg)
                    })
                    .child(
                        Icon::empty()
                            .path("icons/folder.svg")
                            .size(px(14.))
                            .text_color(muted_fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(fg)
                            .child(root_name),
                    ),
            );

        if self.root_expanded {
            for (idx, row) in self.rows.iter().enumerate() {
                let path = row.path.clone();
                let path_menu = row.path.clone();
                let root_for_rel = self.root.clone();
                let is_dir = row.is_dir;
                let selected = self.selected.as_ref() == Some(&row.path)
                    || self.selected_set.contains(&row.path);
                let indent_px = 18.0 + (row.depth as f32) * 14.0;
                let git_badge = self.git_badge_for(&row.path, is_dir);
                let git_color = match git_badge {
                    Some('A' | '?') => Some(theme.success),
                    Some('D') => Some(theme.danger),
                    Some('U') => Some(theme.danger),
                    Some('M' | 'R') => Some(theme.warning),
                    _ => None,
                };
                let color = if row.ignored {
                    muted_fg
                } else {
                    git_color.unwrap_or(fg)
                };
                let panel_weak = cx.entity().downgrade();
                let show_hidden = self.show_hidden;
                let has_clip = !self.clipboard_entries.is_empty();
                let is_zh = lyrel_ui_base::i18n::current_language_code() == "zh-CN";
                list = list.child(
                    h_flex()
                        .id(ElementId::Name(SharedString::from(format!(
                            "file-tree-row-{idx}"
                        ))))
                        .test_support()
                        .flex_none()
                        .h(px(25.))
                        .pl(px(indent_px))
                        .pr(px(8.))
                        .gap(px(5.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(row.ignored, |d| d.opacity(0.55))
                        .when(selected, |d| d.bg(selected_bg))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                                if ev.modifiers.control || ev.modifiers.platform {
                                    if !this.selected_set.remove(&path) {
                                        this.selected_set.insert(path.clone());
                                    }
                                    this.selected = Some(path.clone());
                                    cx.notify();
                                    return;
                                }
                                if ev.modifiers.shift
                                    && let Some(anchor) = this.selected.clone()
                                {
                                    let a_ix = this.rows.iter().position(|r| r.path == anchor);
                                    let b_ix = this.rows.iter().position(|r| r.path == path);
                                    if let (Some(a), Some(b)) = (a_ix, b_ix) {
                                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                                        for r in &this.rows[lo..=hi] {
                                            this.selected_set.insert(r.path.clone());
                                        }
                                        cx.notify();
                                        return;
                                    }
                                }
                                this.selected_set.clear();
                                this.selected_set.insert(path.clone());
                                this.selected = Some(path.clone());
                                if is_dir {
                                    this.toggle_dir(path.clone(), cx);
                                } else if let Some(handler) = this.on_open_file.clone() {
                                    handler(path.clone(), window, cx);
                                }
                                cx.notify();
                            }),
                        )
                        .child(if is_dir {
                            let dir_disc = crate::ui::tree_disclosure::sample(
                                format!("file-tree-dir:{}", row.path.display()),
                                row.expanded,
                                10,
                                window,
                                cx,
                            );
                            crate::ui::tree_disclosure::chevron(
                                dir_disc.progress,
                                px(12.),
                                muted_fg,
                            )
                            .into_any_element()
                        } else {
                            div().w(px(12.)).flex_shrink_0().into_any_element()
                        })
                        .child(
                            Icon::empty()
                                .path(if is_dir {
                                    "icons/folder.svg"
                                } else {
                                    "icons/file.svg"
                                })
                                .size(px(14.))
                                .text_color(muted_fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(color)
                                .child(row.name.clone()),
                        )
                        .when_some(git_badge, |r, badge| {
                            r.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(git_color.unwrap_or(muted_fg))
                                    .child(if badge == '?' {
                                        "U".to_string()
                                    } else {
                                        badge.to_string()
                                    }),
                            )
                        })
                        .context_menu(move |menu, _window, _cx| {
                            let p_open = path_menu.clone();
                            let p_copy = path_menu.clone();
                            let p_rel = path_menu
                                .strip_prefix(&root_for_rel)
                                .unwrap_or(&path_menu)
                                .to_string_lossy()
                                .into_owned();
                            let p_del = path_menu.clone();
                            let pw_open = panel_weak.clone();
                            let pw_new_f = panel_weak.clone();
                            let pw_new_d = panel_weak.clone();
                            let pw_del = panel_weak.clone();
                            let pw_hidden = panel_weak.clone();
                            let pw_refresh = panel_weak.clone();
                            menu.min_w(px(190.))
                                .item(
                                    PopupMenuItem::new(t(L10nKey::FileTreeContextOpen)).on_click(
                                        move |_, window, cx| {
                                            let _ = pw_open.update(cx, |this, cx| {
                                                if is_dir {
                                                    this.toggle_dir(p_open.clone(), cx);
                                                } else if let Some(handler) =
                                                    this.on_open_file.clone()
                                                {
                                                    handler(p_open.clone(), window, cx);
                                                }
                                            });
                                        },
                                    ),
                                )
                                .separator()
                                .item(
                                    PopupMenuItem::new(t(L10nKey::FileTreeContextNewFile))
                                        .on_click(move |_, window, cx| {
                                            let _ = pw_new_f.update(cx, |this, cx| {
                                                this.creating_kind = Some(CreateKind::File);
                                                this.new_entry_input.update(cx, |i, cx| {
                                                    i.set_value(String::new(), window, cx);
                                                    i.focus(window, cx);
                                                });
                                                cx.notify();
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new(t(L10nKey::FileTreeContextNewFolder))
                                        .on_click(move |_, window, cx| {
                                            let _ = pw_new_d.update(cx, |this, cx| {
                                                this.creating_kind = Some(CreateKind::Folder);
                                                this.new_entry_input.update(cx, |i, cx| {
                                                    i.set_value(String::new(), window, cx);
                                                    i.focus(window, cx);
                                                });
                                                cx.notify();
                                            });
                                        }),
                                )
                                .separator()
                                .item(
                                    PopupMenuItem::new(if is_zh { "复制文件" } else { "Copy" })
                                        .on_click({
                                            let pw_c = pw_del.clone();
                                            let p_c = p_del.clone();
                                            move |_, _, cx| {
                                                let _ = pw_c.update(cx, |this, cx| {
                                                    this.copy_or_cut_selection(
                                                        p_c.clone(),
                                                        false,
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new(if is_zh { "剪切文件" } else { "Cut" })
                                        .on_click({
                                            let pw_x = pw_del.clone();
                                            let p_x = p_del.clone();
                                            move |_, _, cx| {
                                                let _ = pw_x.update(cx, |this, cx| {
                                                    this.copy_or_cut_selection(
                                                        p_x.clone(),
                                                        true,
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new(if is_zh { "粘贴" } else { "Paste" })
                                        .disabled(!has_clip)
                                        .on_click({
                                            let pw_v = pw_del.clone();
                                            let p_v = p_del.clone();
                                            move |_, _, cx| {
                                                let dest = if is_dir {
                                                    p_v.clone()
                                                } else {
                                                    p_v.parent()
                                                        .map(Path::to_path_buf)
                                                        .unwrap_or_else(|| p_v.clone())
                                                };
                                                let _ = pw_v.update(cx, |this, cx| {
                                                    this.paste_into_dir(dest, cx);
                                                });
                                            }
                                        }),
                                )
                                .when(!is_dir, |m| {
                                    let pw_dup = pw_del.clone();
                                    let p_dup = p_del.clone();
                                    m.item(
                                        PopupMenuItem::new(if is_zh {
                                            "创建副本"
                                        } else {
                                            "Duplicate"
                                        })
                                        .on_click(
                                            move |_, _, cx| {
                                                let _ = pw_dup.update(cx, |this, cx| {
                                                    this.duplicate_file(p_dup.clone(), cx);
                                                });
                                            },
                                        ),
                                    )
                                })
                                .separator()
                                .item(
                                    PopupMenuItem::new(t(L10nKey::FileTreeContextCopyPath))
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(
                                                gpui_kit::ClipboardItem::new_string(
                                                    p_copy.to_string_lossy().into_owned(),
                                                ),
                                            );
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new(t(L10nKey::FileTreeContextInsertPath))
                                        .on_click({
                                            let pw_ins = pw_del.clone();
                                            move |_, window, cx| {
                                                let inserted = pw_ins
                                                    .read_with(cx, |this, _| {
                                                        this.on_insert_path.clone()
                                                    })
                                                    .ok()
                                                    .flatten();
                                                if let Some(cb) = inserted {
                                                    cb(p_rel.clone(), window, cx);
                                                } else {
                                                    cx.write_to_clipboard(
                                                        gpui_kit::ClipboardItem::new_string(
                                                            p_rel.clone(),
                                                        ),
                                                    );
                                                }
                                            }
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new(t(L10nKey::FileTreeContextRename)).on_click(
                                        {
                                            let pw_ren = pw_del.clone();
                                            let p_ren = p_del.clone();
                                            move |_, window, cx| {
                                                let old_name = p_ren
                                                    .file_name()
                                                    .and_then(|n| n.to_str())
                                                    .unwrap_or("")
                                                    .to_string();
                                                let _ = pw_ren.update(cx, |this, cx| {
                                                    this.creating_kind =
                                                        Some(CreateKind::Rename(p_ren.clone()));
                                                    this.new_entry_input.update(cx, |i, cx| {
                                                        i.set_value(old_name, window, cx);
                                                        i.focus(window, cx);
                                                    });
                                                    cx.notify();
                                                });
                                            }
                                        },
                                    ),
                                )
                                .item(PopupMenuItem::new("在资源管理器中显示").on_click({
                                    let p_rev = p_del.clone();
                                    move |_, _, _| {
                                        let target = if p_rev.is_dir() {
                                            p_rev.clone()
                                        } else {
                                            p_rev
                                                .parent()
                                                .map(Path::to_path_buf)
                                                .unwrap_or_else(|| p_rev.clone())
                                        };
                                        crate::ui::open_external_path(&target);
                                    }
                                }))
                                .separator()
                                .item(
                                    PopupMenuItem::new(if show_hidden {
                                        t(L10nKey::FileTreeContextHideDotfiles)
                                    } else {
                                        t(L10nKey::FileTreeContextShowDotfiles)
                                    })
                                    .on_click(
                                        move |_, _, cx| {
                                            let _ = pw_hidden.update(cx, |this, cx| {
                                                this.show_hidden = !this.show_hidden;
                                                this.refresh(cx);
                                            });
                                        },
                                    ),
                                )
                                .item(PopupMenuItem::new(t(L10nKey::ScmRefresh)).on_click(
                                    move |_, _, cx| {
                                        let _ = pw_refresh.update(cx, |this, cx| {
                                            this.refresh(cx);
                                        });
                                    },
                                ))
                                .separator()
                                .item(
                                    PopupMenuItem::new(t(L10nKey::FileTreeDeleteTitle)).on_click(
                                        move |_, window, cx| {
                                            let name = p_del
                                                .file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("")
                                                .to_string();
                                            let answer = window.prompt(
                                                gpui_kit::PromptLevel::Warning,
                                                &format!("确认删除“{name}”？"),
                                                Some("此操作将永久删除所选文件或目录，无法撤销。"),
                                                &[
                                                    gpui_kit::PromptButton::cancel("取消"),
                                                    gpui_kit::PromptButton::ok("删除"),
                                                ],
                                                cx,
                                            );
                                            let pw = pw_del.clone();
                                            let p_target = p_del.clone();
                                            cx.spawn(async move |cx| {
                                                if matches!(answer.await, Ok(1)) {
                                                    let _ = pw.update(cx, |this, cx| {
                                                        this.selected = Some(p_target);
                                                        let _ = this.remove_selected(cx);
                                                    });
                                                }
                                            })
                                            .detach();
                                        },
                                    ),
                                )
                        })
                        .occlude(true),
                );
            }
        }

        let mut root = v_flex()
            .id("file-tree-panel")
            .size_full()
            .text_color(fg)
            .child(search_row);

        if self.creating_kind.is_some() {
            root = root.child(div().px_2().pb_1().child(Input::new(&self.new_entry_input)));
        }

        root.child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn file_tree_lists_expands_creates_and_deletes_via_host(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let dir = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        host.create_dir(&dir.path().join("src"), true).unwrap();
        host.write_file(&dir.path().join("src").join("main.rs"), b"fn main() {}")
            .unwrap();
        host.write_file(&dir.path().join("README.md"), b"# Hi")
            .unwrap();

        let root = dir.path().to_path_buf();
        let (panel, cx) =
            cx.add_window_view(|window, cx| FileTreePanel::new(host, root.clone(), window, cx));

        panel.update_in(cx, |this, _window, cx| {
            let paths = this.visible_paths();
            assert_eq!(paths.len(), 2);
            assert!(paths[0].ends_with("src"));
            assert!(paths[1].ends_with("README.md"));

            this.toggle_dir(root.join("src"), cx);
            let expanded = this.visible_paths();
            assert!(expanded.iter().any(|p| p.ends_with("main.rs")));

            this.create_file("notes.txt", cx).unwrap();
            assert!(
                this.visible_paths()
                    .iter()
                    .any(|p| p.ends_with("notes.txt"))
            );

            this.selected = Some(root.join("notes.txt"));
            this.remove_selected(cx).unwrap();
            assert!(
                !this
                    .visible_paths()
                    .iter()
                    .any(|p| p.ends_with("notes.txt"))
            );
        });
    }

    #[gpui_kit::test]
    fn dismissing_a_context_menu_does_not_open_the_file_under_pointer(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use gpui_kit::{VisualTestContext, test::TestWindowExt as _};

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        for index in 0..24 {
            host.write_file(&dir.path().join(format!("file-{index:02}.txt")), b"content")
                .unwrap();
        }

        let root = dir.path().to_path_buf();
        let opened = Arc::new(AtomicUsize::new(0));
        let opened_in_handler = opened.clone();
        let window = cx.add_window(|window, cx| {
            let panel = cx.new(|cx| {
                let mut panel = FileTreePanel::new(host, root.clone(), window, cx);
                panel.set_open_file_handler(Arc::new(move |_, _, _| {
                    opened_in_handler.fetch_add(1, Ordering::SeqCst);
                }));
                panel
            });
            gpui_kit::component::Root::new(panel, window, cx)
        });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);

        vcx.update(|window, cx| window.right_click("file-tree-row-0", cx));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("popup-menu").is_some());
            window.click("file-tree-row-23", cx);
        });
        vcx.run_until_parked();
        assert_eq!(
            opened.load(Ordering::SeqCst),
            0,
            "the click that dismisses a menu must not open the file below it"
        );

        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("popup-menu").is_none());
            window.click("file-tree-row-23", cx);
        });
        assert_eq!(opened.load(Ordering::SeqCst), 1);
    }
}
