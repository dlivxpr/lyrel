//! Host-routed Global File & Content Search panel.
//!
//! Uses [`SharedHost::search`] (filename search) and [`SharedHost::search_content`]
//! (full-text / regex content search honoring `.gitignore`) — zero direct
//! filesystem access in the GUI.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div,
};
use lyrel_foundation::host::{ContentLimits, ContentQuery, SharedHost};

pub(crate) type OpenMatchHandler =
    Arc<dyn Fn(PathBuf, Option<u32>, &mut Window, &mut App) + Send + Sync>;
pub(crate) type BackToFilesHandler = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SearchResultRow {
    pub(crate) path: PathBuf,
    pub(crate) line: Option<u32>,
    pub(crate) preview: String,
}

/// Interactive global search panel for files and contents on the active `Host`.
pub(crate) struct GlobalSearchPanel {
    host: SharedHost,
    root: PathBuf,
    query_input: Entity<InputState>,
    _query_sub: Subscription,
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
    results: Vec<SearchResultRow>,
    truncated: bool,
    searching: bool,
    search_gen: u64,
    status_message: Option<String>,
    on_open: Option<OpenMatchHandler>,
    on_back_to_files: Option<BackToFilesHandler>,
}

fn execute_host_search(
    host: &SharedHost,
    root: &PathBuf,
    trimmed: &str,
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
) -> (Vec<SearchResultRow>, bool, Option<String>) {
    let roots = [root.clone()];
    let cq = ContentQuery {
        pattern: trimmed.to_string(),
        case_sensitive,
        whole_word,
        regex,
        show_hidden: false,
    };
    let limits = ContentLimits {
        max_hits: 300,
        max_hits_per_file: 30,
        max_files: 20_000,
        max_file_bytes: 1024 * 1024,
        max_millis: 8_000,
    };
    let content_res = host.search_content(&roots, &cq, &limits);
    let file_res = host.search(&roots, trimmed, 30, 20_000, false);
    let mut results = Vec::new();
    let mut truncated = false;
    let mut err_msg = None;
    match content_res {
        Ok(res) => {
            truncated = res.truncated;
            for hit in res.hits {
                results.push(SearchResultRow {
                    path: hit.path,
                    line: Some(hit.line),
                    preview: hit.text.trim().to_owned(),
                });
            }
        }
        Err(err) => {
            err_msg = Some(format!("搜索失败：{err}"));
        }
    }
    if let Ok(file_hits) = file_res {
        for hit in file_hits {
            if !hit.is_dir
                && !results
                    .iter()
                    .any(|r| r.path == hit.path && r.line.is_none())
            {
                results.push(SearchResultRow {
                    path: hit.path,
                    line: None,
                    preview: format!("文件：{}", hit.name),
                });
            }
        }
    }
    let status = if let Some(err) = err_msg {
        if results.is_empty() {
            Some(err)
        } else {
            Some(format!("{} 条结果（部分失败）", results.len()))
        }
    } else {
        Some(format!(
            "{} 条结果{}",
            results.len(),
            if truncated { "（已截断）" } else { "" }
        ))
    };
    (results, truncated, status)
}

impl GlobalSearchPanel {
    pub(crate) fn new(
        host: SharedHost,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索文件内容或文件名…"));
        let query_sub = cx.subscribe_in(&query_input, window, |this, input, event, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                this.schedule_search(q, cx);
            }
        });
        Self {
            host,
            root,
            query_input,
            _query_sub: query_sub,
            case_sensitive: false,
            whole_word: false,
            regex: false,
            results: Vec::new(),
            truncated: false,
            searching: false,
            search_gen: 0,
            status_message: None,
            on_open: None,
            on_back_to_files: None,
        }
    }

    pub(crate) fn set_open_handler(&mut self, handler: OpenMatchHandler) {
        self.on_open = Some(handler);
    }

    pub(crate) fn set_back_to_files_handler(&mut self, handler: BackToFilesHandler) {
        self.on_back_to_files = Some(handler);
    }

    pub(crate) fn set_host(&mut self, host: SharedHost, cx: &mut Context<Self>) {
        self.host = host;
        cx.notify();
    }

    pub(crate) fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.query_input.update(cx, |inp, cx| inp.focus(window, cx));
    }

    pub(crate) fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.root = root;
        cx.notify();
    }

    pub(crate) fn results(&self) -> &[SearchResultRow] {
        &self.results
    }

    pub(crate) fn schedule_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_gen = self.search_gen.wrapping_add(1);
        let generation = self.search_gen;
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            self.results.clear();
            self.truncated = false;
            self.searching = false;
            self.status_message = None;
            cx.notify();
            return;
        }
        self.searching = true;
        self.status_message = Some("正在搜索…".to_string());
        cx.notify();

        let host = self.host.clone();
        let root = self.root.clone();
        let case_sensitive = self.case_sensitive;
        let whole_word = self.whole_word;
        let regex = self.regex;
        let bg = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            let (results, truncated, status) = bg
                .spawn(async move {
                    execute_host_search(&host, &root, &trimmed, case_sensitive, whole_word, regex)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.search_gen != generation {
                    return;
                }
                this.results = results;
                this.truncated = truncated;
                this.searching = false;
                this.status_message = status;
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn run_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.results.clear();
        self.truncated = false;
        self.searching = false;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            self.status_message = None;
            cx.notify();
            return;
        }
        let host = self.host.clone();
        let root = self.root.clone();
        let case_sensitive = self.case_sensitive;
        let whole_word = self.whole_word;
        let regex = self.regex;
        let trimmed_owned = trimmed.to_string();
        let (results, truncated, status) = crate::ui::off_ui_thread(move || {
            execute_host_search(
                &host,
                &root,
                &trimmed_owned,
                case_sensitive,
                whole_word,
                regex,
            )
        });
        self.results = results;
        self.truncated = truncated;
        self.status_message = status;
        cx.notify();
    }
}

impl Render for GlobalSearchPanel {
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
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("search-back-files")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.secondary).text_color(theme.foreground))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    if let Some(cb) = this.on_back_to_files.clone() {
                                        cb(window, cx);
                                    }
                                }),
                            )
                            .child("← 文件"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("全文搜索"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        div()
                            .id("search-case")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .bg(if self.case_sensitive {
                                theme.primary
                            } else {
                                theme.secondary
                            })
                            .text_color(if self.case_sensitive {
                                theme.primary_foreground
                            } else {
                                theme.foreground
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.case_sensitive = !this.case_sensitive;
                                    let q = this.query_input.read(cx).value().to_string();
                                    this.schedule_search(q, cx);
                                }),
                            )
                            .child("Aa"),
                    )
                    .child(
                        div()
                            .id("search-whole-word")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .bg(if self.whole_word {
                                theme.primary
                            } else {
                                theme.secondary
                            })
                            .text_color(if self.whole_word {
                                theme.primary_foreground
                            } else {
                                theme.foreground
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.whole_word = !this.whole_word;
                                    let q = this.query_input.read(cx).value().to_string();
                                    this.schedule_search(q, cx);
                                }),
                            )
                            .child("ab"),
                    )
                    .child(
                        div()
                            .id("search-regex")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .bg(if self.regex {
                                theme.primary
                            } else {
                                theme.secondary
                            })
                            .text_color(if self.regex {
                                theme.primary_foreground
                            } else {
                                theme.foreground
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.regex = !this.regex;
                                    let q = this.query_input.read(cx).value().to_string();
                                    this.schedule_search(q, cx);
                                }),
                            )
                            .child(".*"),
                    ),
            );

        let mut list = div()
            .id("global-search-results")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2();
        for (idx, row) in self.results.iter().take(150).enumerate() {
            let path = row.path.clone();
            let line = row.line;
            let loc = row.line.map(|l| format!(":{l}")).unwrap_or_default();
            let rel_display = row
                .path
                .strip_prefix(&self.root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| {
                    row.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| row.path.display().to_string())
                });
            list = list.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "search-hit-{idx}"
                    ))))
                    .flex_none()
                    .px_1p5()
                    .py_1()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.secondary))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(handler) = this.on_open.clone() {
                                handler(path.clone(), line, window, cx);
                            }
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(format!("{rel_display}{loc}")),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(row.preview.clone()),
                            ),
                    ),
            );
        }

        let mut root = div()
            .id("global-search-panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(div().px_2().py_1().child(Input::new(&self.query_input)));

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
    fn global_search_finds_content_and_filename_hits_via_host(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let dir = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        host.write_file(
            &dir.path().join("alpha.rs"),
            b"pub fn needle_token() -> usize { 42 }\n",
        )
        .unwrap();

        let (panel, cx) = cx.add_window_view(|window, cx| {
            GlobalSearchPanel::new(host, dir.path().to_path_buf(), window, cx)
        });
        panel.update_in(cx, |this, _window, cx| {
            this.run_search("needle_token", cx);
            assert!(
                this.results()
                    .iter()
                    .any(|r| r.line == Some(1) && r.preview.contains("needle_token")),
                "expected content match in alpha.rs: {:?}",
                this.results()
            );
        });
    }
}
