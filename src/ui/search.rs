//! Host-routed Global File & Content Search and Cross-File Replace panel.
//!
//! Uses [`SharedHost::search`] (filename search), [`SharedHost::search_content`]
//! (full-text / regex content search honoring `.gitignore`), and
//! [`SharedHost::write_document`] with [`WriteBaseline::Version`] for safe
//! cross-file replacement — zero direct filesystem access in the GUI.
//!
//! Coordinates with open editor drafts so dirty unsaved buffers are never
//! silently clobbered behind the user's back.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div,
};
use lyrel_foundation::host::content_search::replace_in_text;
use lyrel_foundation::host::{
    ContentLimits, ContentQuery, DocumentVersion, SharedHost, WriteBaseline,
};

pub(crate) type OpenMatchHandler =
    Arc<dyn Fn(PathBuf, Option<u32>, &mut Window, &mut App) + Send + Sync>;
pub(crate) type BackToFilesHandler = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;
/// Looks up whether `path` currently has an open editor/draft buffer: `Some((text, is_dirty))`.
pub(crate) type OpenDraftLookupHandler =
    Arc<dyn Fn(&Path, &App) -> Option<(String, bool)> + Send + Sync>;
/// Synchronizes an open editor/draft buffer after replacement (`mark_dirty`: keep buffer dirty if only in-memory draft was updated).
pub(crate) type OpenDraftSyncHandler =
    Arc<dyn Fn(&Path, &str, bool, &mut Window, &mut App) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SearchResultRow {
    pub(crate) path: PathBuf,
    pub(crate) line: Option<u32>,
    pub(crate) preview: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReplaceScope {
    SingleLine { path: PathBuf, line: u32 },
    AllMatchedFiles,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingDirtyReplace {
    pub(crate) scope: ReplaceScope,
    pub(crate) dirty_paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReplaceSummary {
    pub(crate) replacements: usize,
    pub(crate) files_changed: usize,
    pub(crate) skipped_or_failed: Vec<String>,
}

/// Interactive global search & cross-file replace panel on the active `Host`.
pub(crate) struct GlobalSearchPanel {
    host: SharedHost,
    root: PathBuf,
    query_input: Entity<InputState>,
    replace_input: Entity<InputState>,
    _query_sub: Subscription,
    show_replace: bool,
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
    results: Vec<SearchResultRow>,
    truncated: bool,
    searching: bool,
    search_gen: u64,
    status_message: Option<String>,
    pending_dirty_replace: Option<PendingDirtyReplace>,
    on_open: Option<OpenMatchHandler>,
    on_back_to_files: Option<BackToFilesHandler>,
    on_lookup_open_draft: Option<OpenDraftLookupHandler>,
    on_sync_open_draft: Option<OpenDraftSyncHandler>,
}

fn execute_host_search(
    host: &SharedHost,
    root: &std::path::Path,
    trimmed: &str,
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
) -> (Vec<SearchResultRow>, bool, Option<String>) {
    let roots = [root.to_path_buf()];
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

const MAX_REPLACE_FILE_BYTES: u64 = 4 * 1024 * 1024;

fn replace_file_via_host(
    host: &SharedHost,
    path: &Path,
    query: &ContentQuery,
    replacement: &str,
    only_line: Option<u32>,
) -> Result<(String, usize), String> {
    let raw = host
        .read_file(path, MAX_REPLACE_FILE_BYTES)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let text = std::str::from_utf8(&raw)
        .map_err(|_| format!("{}: binary or non-UTF-8 file skipped", path.display()))?;
    let (updated, count) = replace_in_text(text, query, replacement, only_line)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if count == 0 {
        return Ok((updated, 0));
    }
    let baseline = WriteBaseline::Version(DocumentVersion::of_bytes(&raw));
    host.write_document(path, updated.as_bytes(), baseline)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((updated, count))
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
        let replace_input = cx.new(|cx| InputState::new(window, cx).placeholder("替换为…"));
        let query_sub = cx.subscribe_in(&query_input, window, |this, input, event, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                this.pending_dirty_replace = None;
                this.schedule_search(q, cx);
            }
        });
        Self {
            host,
            root,
            query_input,
            replace_input,
            _query_sub: query_sub,
            show_replace: false,
            case_sensitive: false,
            whole_word: false,
            regex: false,
            results: Vec::new(),
            truncated: false,
            searching: false,
            search_gen: 0,
            status_message: None,
            pending_dirty_replace: None,
            on_open: None,
            on_back_to_files: None,
            on_lookup_open_draft: None,
            on_sync_open_draft: None,
        }
    }

    pub(crate) fn set_open_handler(&mut self, handler: OpenMatchHandler) {
        self.on_open = Some(handler);
    }

    pub(crate) fn set_back_to_files_handler(&mut self, handler: BackToFilesHandler) {
        self.on_back_to_files = Some(handler);
    }

    pub(crate) fn set_open_draft_handlers(
        &mut self,
        lookup: OpenDraftLookupHandler,
        sync: OpenDraftSyncHandler,
    ) {
        self.on_lookup_open_draft = Some(lookup);
        self.on_sync_open_draft = Some(sync);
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

    #[allow(dead_code)]
    pub(crate) fn results(&self) -> &[SearchResultRow] {
        &self.results
    }

    #[allow(dead_code)]
    pub(crate) fn pending_dirty_replace(&self) -> Option<&PendingDirtyReplace> {
        self.pending_dirty_replace.as_ref()
    }

    pub(crate) fn toggle_replace_bar(&mut self, cx: &mut Context<Self>) {
        self.show_replace = !self.show_replace;
        if !self.show_replace {
            self.pending_dirty_replace = None;
        }
        cx.notify();
    }

    fn current_query(&self, cx: &App) -> ContentQuery {
        ContentQuery {
            pattern: self.query_input.read(cx).value().trim().to_string(),
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            regex: self.regex,
            show_hidden: false,
        }
    }

    fn target_paths_for_scope(&self, scope: &ReplaceScope) -> Vec<(PathBuf, Option<u32>)> {
        match scope {
            ReplaceScope::SingleLine { path, line } => vec![(path.clone(), Some(*line))],
            ReplaceScope::AllMatchedFiles => {
                let mut seen = BTreeSet::new();
                let mut targets = Vec::new();
                for row in &self.results {
                    if row.line.is_some() && seen.insert(row.path.clone()) {
                        targets.push((row.path.clone(), None));
                    }
                }
                targets
            }
        }
    }

    /// Executes a single-hit or cross-file Replace All.
    ///
    /// If `allow_dirty_drafts` is `false` and any target file has an unsaved open draft,
    /// records `pending_dirty_replace` and returns `None` so the user can explicitly confirm.
    pub(crate) fn execute_replace(
        &mut self,
        scope: ReplaceScope,
        allow_dirty_drafts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ReplaceSummary> {
        let query = self.current_query(cx);
        if query.pattern.is_empty() {
            self.status_message = Some("请输入要搜索的内容".into());
            cx.notify();
            return None;
        }
        let replacement = self.replace_input.read(cx).value().to_string();
        let targets = self.target_paths_for_scope(&scope);
        if targets.is_empty() {
            self.status_message = Some("没有可替换的匹配项".into());
            cx.notify();
            return None;
        }

        // Check open drafts before touching any file.
        let mut open_drafts: Vec<(PathBuf, Option<u32>, Option<(String, bool)>)> =
            Vec::with_capacity(targets.len());
        let mut dirty_paths = Vec::new();
        for (path, only_line) in targets {
            let draft = self
                .on_lookup_open_draft
                .as_ref()
                .and_then(|lookup| lookup(&path, cx));
            if let Some((_, true)) = draft {
                dirty_paths.push(path.clone());
            }
            open_drafts.push((path, only_line, draft));
        }

        if !allow_dirty_drafts && !dirty_paths.is_empty() {
            self.pending_dirty_replace = Some(PendingDirtyReplace {
                scope,
                dirty_paths: dirty_paths.clone(),
            });
            self.status_message = Some(format!(
                "{} 个目标文件存在未保存草稿，请确认是否同步替换",
                dirty_paths.len()
            ));
            cx.notify();
            return None;
        }

        self.pending_dirty_replace = None;
        let mut summary = ReplaceSummary::default();
        let mut synced_updates: Vec<(PathBuf, String, bool)> = Vec::new();
        let mut disk_targets: Vec<(PathBuf, Option<u32>, bool)> = Vec::new();

        for (path, only_line, draft) in open_drafts {
            if let Some((draft_text, true)) = draft {
                // Dirty open draft: apply replacement directly to the in-memory draft
                // so the user's unsaved edits are preserved and kept dirty until Save.
                match replace_in_text(&draft_text, &query, &replacement, only_line) {
                    Ok((updated, count)) if count > 0 => {
                        summary.replacements += count;
                        summary.files_changed += 1;
                        synced_updates.push((path, updated, true));
                    }
                    Ok(_) => {}
                    Err(e) => summary
                        .skipped_or_failed
                        .push(format!("{}: {e}", path.display())),
                }
            } else {
                let is_open_clean = draft.is_some();
                disk_targets.push((path, only_line, is_open_clean));
            }
        }

        if !disk_targets.is_empty() {
            let host = self.host.clone();
            let q = query.clone();
            let repl = replacement.clone();
            let disk_outcomes = crate::ui::off_ui_thread(move || {
                let mut out = Vec::with_capacity(disk_targets.len());
                for (path, only_line, is_open_clean) in disk_targets {
                    let res = replace_file_via_host(&host, &path, &q, &repl, only_line);
                    out.push((path, is_open_clean, res));
                }
                out
            });
            for (path, is_open_clean, res) in disk_outcomes {
                match res {
                    Ok((updated, count)) if count > 0 => {
                        summary.replacements += count;
                        summary.files_changed += 1;
                        if is_open_clean {
                            synced_updates.push((path, updated, false));
                        }
                    }
                    Ok(_) => {}
                    Err(err) => summary.skipped_or_failed.push(err),
                }
            }
        }

        if let Some(sync_cb) = self.on_sync_open_draft.clone() {
            for (path, updated, mark_dirty) in &synced_updates {
                sync_cb(path, updated, *mark_dirty, window, cx);
            }
        }

        let err_suffix = if summary.skipped_or_failed.is_empty() {
            String::new()
        } else {
            format!("（{} 个文件失败/跳过）", summary.skipped_or_failed.len())
        };
        let status = format!(
            "已替换 {} 处（{} 个文件）{err_suffix}",
            summary.replacements, summary.files_changed
        );

        // Re-run search synchronously off UI thread to refresh remaining hits, keeping replacement summary.
        let host = self.host.clone();
        let root = self.root.clone();
        let pattern = query.pattern.clone();
        let case_sensitive = self.case_sensitive;
        let whole_word = self.whole_word;
        let regex = self.regex;
        let (results, truncated, _) = crate::ui::off_ui_thread(move || {
            execute_host_search(&host, &root, &pattern, case_sensitive, whole_word, regex)
        });
        self.results = results;
        self.truncated = truncated;
        self.status_message = Some(status);
        cx.notify();
        Some(summary)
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
        self.pending_dirty_replace = None;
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

    #[cfg(test)]
    pub(crate) fn set_query_and_replace_for_test(
        &mut self,
        query: &str,
        replace: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.query_input
            .update(cx, |inp, cx| inp.set_value(query.to_string(), window, cx));
        self.replace_input
            .update(cx, |inp, cx| inp.set_value(replace.to_string(), window, cx));
        self.show_replace = true;
        self.run_search(query, cx);
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn set_regex_for_test(&mut self, regex: bool) {
        self.regex = regex;
    }
}

impl Render for GlobalSearchPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let content_hit_count = self.results.iter().filter(|r| r.line.is_some()).count();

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
                            .id("search-toggle-replace")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .bg(if self.show_replace {
                                theme.primary
                            } else {
                                theme.secondary
                            })
                            .text_color(if self.show_replace {
                                theme.primary_foreground
                            } else {
                                theme.foreground
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_replace_bar(cx);
                                }),
                            )
                            .child("替换"),
                    )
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
            let path_replace = row.path.clone();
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

            let mut item = div()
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
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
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

            if self.show_replace
                && let Some(line_no) = line
            {
                item = item.child(
                    div().flex().flex_row().justify_end().pt_0p5().child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "search-replace-hit-{idx}"
                            ))))
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .bg(theme.secondary)
                            .text_color(theme.foreground)
                            .hover(|s| s.bg(theme.primary).text_color(theme.primary_foreground))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.execute_replace(
                                        ReplaceScope::SingleLine {
                                            path: path_replace.clone(),
                                            line: line_no,
                                        },
                                        false,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child("替换此行"),
                    ),
                );
            }

            list = list.child(item);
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

        if self.show_replace {
            root = root.child(
                div()
                    .px_2()
                    .pb_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.replace_input)),
                    )
                    .child(
                        div()
                            .id("search-replace-all")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .bg(if content_hit_count > 0 {
                                theme.primary
                            } else {
                                theme.secondary
                            })
                            .text_color(if content_hit_count > 0 {
                                theme.primary_foreground
                            } else {
                                theme.muted_foreground
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_replace(
                                        ReplaceScope::AllMatchedFiles,
                                        false,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child("全部替换"),
                    ),
            );
        }

        if let Some(pending) = self.pending_dirty_replace.clone() {
            let dirty_count = pending.dirty_paths.len();
            let scope = pending.scope.clone();
            root = root.child(
                div()
                    .mx_2()
                    .mb_1()
                    .p_2()
                    .rounded_md()
                    .bg(theme.warning.opacity(0.15))
                    .border_1()
                    .border_color(theme.warning)
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!(
                                "{dirty_count} 个文件在编辑器中有未保存草稿。是否同步替换草稿并写入其余文件？"
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .justify_end()
                            .child(
                                div()
                                    .id("search-dirty-cancel")
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .text_xs()
                                    .cursor_pointer()
                                    .bg(theme.secondary)
                                    .text_color(theme.foreground)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.pending_dirty_replace = None;
                                            cx.notify();
                                        }),
                                    )
                                    .child("取消"),
                            )
                            .child(
                                div()
                                    .id("search-dirty-confirm")
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .text_xs()
                                    .cursor_pointer()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            this.execute_replace(
                                                scope.clone(),
                                                true,
                                                window,
                                                cx,
                                            );
                                        }),
                                    )
                                    .child("同步草稿并替换"),
                            ),
                    ),
            );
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
    use std::sync::Mutex;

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

    #[gpui_kit::test]
    fn global_search_replace_all_and_dirty_draft_protection(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let dir = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        let file_a = dir.path().join("a.rs");
        let file_b = dir.path().join("b.rs");
        host.write_file(&file_a, b"let old_sym = 1;\nlet old_sym = 2;\n")
            .unwrap();
        host.write_file(&file_b, b"fn old_sym() {}\n").unwrap();

        let synced: Arc<Mutex<Vec<(PathBuf, String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let synced_cb = synced.clone();
        let file_b_dirty = file_b.clone();

        let (panel, cx) = cx.add_window_view(|window, cx| {
            let mut p = GlobalSearchPanel::new(host.clone(), dir.path().to_path_buf(), window, cx);
            p.set_open_draft_handlers(
                Arc::new(move |path, _cx| {
                    if path == file_b_dirty {
                        Some(("fn old_sym() { /* unsaved */ }\n".to_string(), true))
                    } else {
                        None
                    }
                }),
                Arc::new(move |path, text, dirty, _w, _cx| {
                    synced_cb
                        .lock()
                        .unwrap()
                        .push((path.to_path_buf(), text.to_string(), dirty));
                }),
            );
            p
        });

        panel.update_in(cx, |this, window, cx| {
            this.set_query_and_replace_for_test("old_sym", "new_sym", window, cx);
            // Without confirmation, dirty draft in b.rs must pause and warn rather than clobber.
            let paused = this.execute_replace(ReplaceScope::AllMatchedFiles, false, window, cx);
            assert!(paused.is_none());
            assert!(this.pending_dirty_replace().is_some());
            assert_eq!(
                String::from_utf8(host.read_file(&file_a, 4096).unwrap()).unwrap(),
                "let old_sym = 1;\nlet old_sym = 2;\n"
            );

            // Confirming syncs dirty draft in memory (preserving unsaved comment) and writes clean file_a via Host.
            let summary = this
                .execute_replace(ReplaceScope::AllMatchedFiles, true, window, cx)
                .expect("confirmed replace should complete");
            assert_eq!(summary.files_changed, 2);
            assert_eq!(summary.replacements, 3);
        });

        assert_eq!(
            String::from_utf8(host.read_file(&file_a, 4096).unwrap()).unwrap(),
            "let new_sym = 1;\nlet new_sym = 2;\n"
        );
        // Dirty b.rs was synced in memory without losing the user's unsaved edit.
        let guard = synced.lock().unwrap();
        assert_eq!(guard.len(), 1);
        assert_eq!(guard[0].0, file_b);
        assert_eq!(guard[0].1, "fn new_sym() { /* unsaved */ }\n");
        assert!(guard[0].2, "dirty draft stays marked dirty until saved");
    }
}
