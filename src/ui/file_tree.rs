//! Host-routed File Tree panel for local and remote Next workspaces.
//!
//! All filesystem inspection and mutations run through [`SharedHost`]
//! (`LocalHost`, `NextRemoteHost`, or `SftpHost`) — never `std::fs` directly.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
};
use lyrel_foundation::host::{Entry, SharedHost};

/// Callback invoked when the user clicks a file entry to open it in the
/// workspace (`Code`, `Document`, `Markdown`, or HTML preview `Webview`).
pub(crate) type OpenFileHandler = Arc<dyn Fn(PathBuf, &mut Window, &mut App) + Send + Sync>;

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
    show_hidden: bool,
    filter_input: Entity<InputState>,
    new_entry_input: Entity<InputState>,
    creating_kind: Option<CreateKind>,
    status_message: Option<String>,
    on_open_file: Option<OpenFileHandler>,
    _filter_sub: Subscription,
    _new_entry_sub: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CreateKind {
    File,
    Folder,
}

impl FileTreePanel {
    pub(crate) fn new(
        host: SharedHost,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files..."));
        let new_entry_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("New name (Enter to create)"));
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
            show_hidden: false,
            filter_input,
            new_entry_input,
            creating_kind: None,
            status_message: None,
            on_open_file: None,
            _filter_sub: filter_sub,
            _new_entry_sub: new_entry_sub,
        };
        panel.rebuild_rows("");
        panel
    }

    pub(crate) fn set_open_file_handler(&mut self, handler: OpenFileHandler) {
        self.on_open_file = Some(handler);
    }

    pub(crate) fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.root != root {
            self.root = root;
            self.expanded.clear();
            self.selected = None;
            self.refresh(cx);
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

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
        self.host.create_file_new(&target)?;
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
        self.host.create_dir(&target, true)?;
        self.expanded.insert(target);
        self.status_message = Some(format!("Created folder {rel_name}"));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn remove_selected(&mut self, cx: &mut Context<Self>) -> std::io::Result<()> {
        let Some(path) = self.selected.clone() else {
            return Ok(());
        };
        let is_dir = self.host.stat(&path).is_ok_and(|m| m.is_dir);
        self.host.remove(&path, is_dir)?;
        self.selected = None;
        self.status_message = Some(format!("Removed {}", path.display()));
        self.refresh(cx);
        Ok(())
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let filter = self
            .filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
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

    fn rebuild_rows(&mut self, filter: &str) {
        self.rows.clear();
        let root = self.root.clone();
        self.walk_dir(&root, 0, filter);
    }

    fn walk_dir(&mut self, dir: &Path, depth: usize, filter: &str) {
        if depth > 12 || self.rows.len() >= 1000 {
            return;
        }
        let Ok(mut entries) = self.host.read_dir(dir, Some(&self.root)) else {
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
            let matches_filter = filter.is_empty() || name.to_ascii_lowercase().contains(filter);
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Files"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("file-tree-new-file")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .text_xs()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.creating_kind = Some(CreateKind::File);
                                    cx.notify();
                                }),
                            )
                            .child("+File"),
                    )
                    .child(
                        div()
                            .id("file-tree-new-dir")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .text_xs()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.creating_kind = Some(CreateKind::Folder);
                                    cx.notify();
                                }),
                            )
                            .child("+Dir"),
                    )
                    .child(
                        div()
                            .id("file-tree-hidden")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .text_xs()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.show_hidden = !this.show_hidden;
                                    this.refresh(cx);
                                }),
                            )
                            .child(if self.show_hidden {
                                "Dot:On"
                            } else {
                                "Dot:Off"
                            }),
                    )
                    .child(
                        div()
                            .id("file-tree-refresh")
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
                    ),
            );

        let mut list = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .py_1();

        for (idx, row) in self.rows.iter().enumerate() {
            let path = row.path.clone();
            let is_dir = row.is_dir;
            let selected = self.selected.as_ref() == Some(&row.path);
            let indent = "  ".repeat(row.depth);
            let icon = if is_dir {
                if row.expanded { "▾ " } else { "▸ " }
            } else {
                "  "
            };
            let label = format!("{indent}{icon}{}", row.name);
            let color = if row.ignored {
                theme.muted_foreground
            } else {
                theme.foreground
            };
            list = list.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "file-tree-row-{idx}"
                    ))))
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .cursor_pointer()
                    .bg(if selected {
                        theme.secondary
                    } else {
                        theme.background
                    })
                    .text_color(color)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.selected = Some(path.clone());
                            if is_dir {
                                this.toggle_dir(path.clone(), cx);
                            } else if let Some(handler) = this.on_open_file.clone() {
                                handler(path.clone(), window, cx);
                            }
                            cx.notify();
                        }),
                    )
                    .child(label),
            );
        }

        let mut root = div()
            .id("file-tree-panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(div().px_2().py_1().child(Input::new(&self.filter_input)));

        if self.creating_kind.is_some() {
            root = root.child(div().px_2().pb_1().child(Input::new(&self.new_entry_input)));
        }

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
}
