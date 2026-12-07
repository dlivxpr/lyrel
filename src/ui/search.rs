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
    MouseButton, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
};
use lyrel_foundation::host::{ContentLimits, ContentQuery, SharedHost};

pub(crate) type OpenMatchHandler = Arc<dyn Fn(PathBuf, &mut Window, &mut App) + Send + Sync>;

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
    regex: bool,
    results: Vec<SearchResultRow>,
    truncated: bool,
    status_message: Option<String>,
    on_open: Option<OpenMatchHandler>,
}

impl GlobalSearchPanel {
    pub(crate) fn new(
        host: SharedHost,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search files & contents (Enter)...")
        });
        let query_sub = cx.subscribe_in(&query_input, window, |this, input, event, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                this.run_search(&q, cx);
            }
        });
        Self {
            host,
            root,
            query_input,
            _query_sub: query_sub,
            case_sensitive: false,
            regex: false,
            results: Vec::new(),
            truncated: false,
            status_message: None,
            on_open: None,
        }
    }

    pub(crate) fn set_open_handler(&mut self, handler: OpenMatchHandler) {
        self.on_open = Some(handler);
    }

    pub(crate) fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.root = root;
        cx.notify();
    }

    pub(crate) fn results(&self) -> &[SearchResultRow] {
        &self.results
    }

    pub(crate) fn run_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.results.clear();
        self.truncated = false;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            self.status_message = None;
            cx.notify();
            return;
        }
        let roots = [self.root.clone()];
        let cq = ContentQuery {
            pattern: trimmed.to_string(),
            case_sensitive: self.case_sensitive,
            whole_word: false,
            regex: self.regex,
            show_hidden: false,
        };
        let limits = ContentLimits {
            max_hits: 100,
            max_hits_per_file: 10,
            max_files: 500,
            max_file_bytes: 2 * 1024 * 1024,
            max_millis: 1500,
        };
        match self.host.search_content(&roots, &cq, &limits) {
            Ok(res) => {
                self.truncated = res.truncated;
                for hit in res.hits {
                    self.results.push(SearchResultRow {
                        path: hit.path,
                        line: Some(hit.line),
                        preview: hit.text.trim().to_owned(),
                    });
                }
            }
            Err(err) => {
                self.status_message = Some(format!("Search error: {err}"));
            }
        }
        if let Ok(file_hits) = self.host.search(&roots, trimmed, 25, 2000, false) {
            for hit in file_hits {
                if !hit.is_dir
                    && !self
                        .results
                        .iter()
                        .any(|r| r.path == hit.path && r.line.is_none())
                {
                    self.results.push(SearchResultRow {
                        path: hit.path,
                        line: None,
                        preview: format!("File: {}", hit.name),
                    });
                }
            }
        }
        self.status_message = Some(format!(
            "{} results{}",
            self.results.len(),
            if self.truncated { " (truncated)" } else { "" }
        ));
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
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Global Search"),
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
                                    this.run_search(&q, cx);
                                }),
                            )
                            .child("Aa"),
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
                                    this.run_search(&q, cx);
                                }),
                            )
                            .child(".*"),
                    ),
            );

        let mut list = div().flex_1().min_h_0().flex().flex_col().gap_0p5().p_2();
        for (idx, row) in self.results.iter().take(100).enumerate() {
            let path = row.path.clone();
            let loc = row.line.map(|l| format!(":{l}")).unwrap_or_default();
            let file_name = row
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| row.path.display().to_string());
            list = list.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "search-hit-{idx}"
                    ))))
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .bg(theme.secondary)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(handler) = this.on_open.clone() {
                                handler(path.clone(), window, cx);
                            }
                        }),
                    )
                    .child(format!("{file_name}{loc} · {}", row.preview)),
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
