//! Lyrel-owned table insertion and keyboard-accessible table/code command surfaces.
//! Rendering/editing stays in the MIT-derived editor; no GPL application UI is imported.
use super::super::*;
use gpui_kit::component::{
    Selectable as _,
    highlighter::{HighlightTheme, LanguageRegistry},
    popover::Popover,
};
use gpui_kit::{
    App, Bounds, FocusHandle, HighlightStyle, IntoElement, Pixels, Render, RenderOnce, WeakEntity,
};
use lyrel_markdown_editor::EditorState as MarkdownEditor;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    rc::Rc,
};

/// Maximum number of fenced code blocks retained in a single Markdown editor's
/// syntax-highlight cache. Bounds memory for very large documents while
/// preventing multi-block same-language thrashing across paint frames.
const MAX_CACHED_CODE_BLOCKS: usize = 256;

fn hash_source(source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

struct CachedCodeBlock {
    source: String,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    last_used: u64,
}

/// Bounded LRU cache for Markdown fenced code-block syntax highlights.
///
/// Keyed by `(canonical_language, content_hash)` (with exact source equality
/// verification) and invalidated whenever the active [`HighlightTheme`]
/// pointer changes. Uses Lyrel's unified hybrid Tree-sitter + TextMate
/// highlighter so all 200+ supported languages share the active theme palette.
pub(crate) struct MarkdownCodeHighlightCache {
    capacity: usize,
    theme: Option<Arc<HighlightTheme>>,
    entries: HashMap<(String, u64), CachedCodeBlock>,
    tick: u64,
    hits: u64,
    misses: u64,
}

impl Default for MarkdownCodeHighlightCache {
    fn default() -> Self {
        Self::new(MAX_CACHED_CODE_BLOCKS)
    }
}

impl MarkdownCodeHighlightCache {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            theme: None,
            entries: HashMap::new(),
            tick: 0,
            hits: 0,
            misses: 0,
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    pub(crate) fn highlight(
        &mut self,
        language: &str,
        source: &str,
        theme: &Arc<HighlightTheme>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if source.is_empty() {
            return Vec::new();
        }
        let canonical = crate::highlighter::canonical_language_name(language);
        if canonical == "text" || !crate::highlighter::has_highlighter(&canonical) {
            return Vec::new();
        }
        if self
            .theme
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, theme))
        {
            self.entries.clear();
            self.theme = Some(Arc::clone(theme));
        }

        let key = (canonical.clone(), hash_source(source));
        let now = self.next_tick();
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.source == source
        {
            entry.last_used = now;
            self.hits += 1;
            return entry.styles.clone();
        }

        self.misses += 1;
        let styles = crate::highlighter::highlight_code_spans(&canonical, source, theme.as_ref());
        if !self.entries.contains_key(&key)
            && self.entries.len() >= self.capacity
            && let Some(evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&evict_key);
        }
        self.entries.insert(
            key,
            CachedCodeBlock {
                source: source.to_string(),
                styles: styles.clone(),
                last_used: now,
            },
        );
        styles
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

fn markdown_code_languages() -> Vec<SharedString> {
    let mut set = BTreeSet::<String>::new();
    for language in LanguageRegistry::singleton().languages() {
        set.insert(language.to_string());
    }
    for option in crate::highlighter::supported_languages() {
        set.insert(option.id.to_string());
    }
    set.remove("text");
    let mut languages: Vec<SharedString> = Vec::with_capacity(set.len() + 1);
    languages.push("text".into());
    languages.extend(set.into_iter().map(SharedString::from));
    languages
}

pub fn configure(editor: &mut MarkdownEditor, _: &mut Context<MarkdownEditor>) {
    editor.set_code_languages(markdown_code_languages());
    let cache = RefCell::new(MarkdownCodeHighlightCache::default());
    editor.set_code_highlighter(move |language, source, cx| {
        let theme = cx.theme().highlight_theme.clone();
        cache.borrow_mut().highlight(language, source, &theme)
    });
}

#[derive(IntoElement)]
struct Controls {
    editor: Entity<MarkdownEditor>,
    pane_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}
impl RenderOnce for Controls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id: SharedString = format!("markdown-table-code-{:?}", self.editor.entity_id()).into();
        let pane_bounds = self.pane_bounds;
        let view = window.use_keyed_state(id.clone(), cx, |window, cx| {
            cx.new(|cx| TableCodeControls::new(self.editor, pane_bounds, window, cx))
        });
        div().id(id).child(view.read(cx).clone())
    }
}

pub fn render_controls(
    editor: &Entity<MarkdownEditor>,
    pane_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
) -> AnyElement {
    Controls {
        editor: editor.clone(),
        pane_bounds,
    }
    .into_any_element()
}

pub fn open_table_picker(editor: &Entity<MarkdownEditor>, _: &mut Window, cx: &mut App) {
    editor.update(cx, |_, cx| {
        cx.emit(lyrel_markdown_editor::EditorEvent::InsertTable)
    });
}

struct TableCodeControls {
    editor: WeakEntity<MarkdownEditor>,
    picker: Entity<TablePicker>,
    pane_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    open: bool,
    _subscriptions: Vec<Subscription>,
}
impl TableCodeControls {
    fn new(
        editor: Entity<MarkdownEditor>,
        pane_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let picker = cx.new(|cx| TablePicker::new(editor.downgrade(), window, cx));
        let document = editor.read(cx).document().clone();
        let subscriptions = vec![
            cx.observe(&editor, |_, _, cx| cx.notify()),
            cx.observe(&document, |_, _, cx| cx.notify()),
            cx.subscribe(&picker, |this, _, _: &gpui_kit::DismissEvent, cx| {
                this.open = false;
                cx.notify();
            }),
            cx.subscribe_in(&editor, window, |this, _, event, window, cx| {
                if matches!(event, lyrel_markdown_editor::EditorEvent::InsertTable) {
                    this.open = true;
                    this.picker.update(cx, |picker, cx| picker.reset(cx));
                    let picker = this.picker.clone();
                    let focus = picker.read(cx).focus.clone();
                    focus.focus(window, cx);
                    window.on_next_frame(move |window, cx| {
                        let focus = picker.read(cx).focus.clone();
                        focus.focus(window, cx);
                    });
                    cx.notify();
                }
            }),
        ];
        Self {
            editor: editor.downgrade(),
            picker,
            pane_bounds,
            open: false,
            _subscriptions: subscriptions,
        }
    }
}

fn command_item(
    editor: &Entity<MarkdownEditor>,
    label: L10nKey,
    command: impl Fn(&mut MarkdownEditor, &mut Window, &mut Context<MarkdownEditor>) + 'static,
) -> PopupMenuItem {
    let editor = editor.downgrade();
    PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
        if let Some(editor) = editor.upgrade() {
            editor.update(cx, |editor, cx| {
                command(editor, window, cx);
                editor.focus_handle(cx).focus(window, cx);
            });
        }
    })
}

impl Render for TableCodeControls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.editor.upgrade() else {
            return h_flex();
        };
        if editor.read(cx).is_source_only() {
            return h_flex();
        }
        let code = editor.read(cx).caret_code_language();
        let code_editor = editor.clone();
        let copy_editor = editor.clone();
        let menu_editor = editor.clone();
        h_flex()
            .flex_none()
            .justify_end()
            .gap_1()
            .px_2()
            .when(self.open, |row| {
                row.child(
                    Popover::new("markdown-table-insertion-picker")
                        .open(self.open)
                        .when_some(self.pane_bounds.get(), |popover, boundary| {
                            popover.boundary(boundary)
                        })
                        .track_focus(&self.picker.read(cx).focus)
                        .on_open_change(cx.listener(move |this, open, window, cx| {
                            this.open = *open;
                            if *open {
                                this.picker.update(cx, |picker, cx| {
                                    picker.reset(cx);
                                    picker.focus.focus(window, cx);
                                });
                            } else {
                                menu_editor.read(cx).focus_handle(cx).focus(window, cx);
                            }
                            cx.notify();
                        }))
                        // Command-only picker: a zero-size selectable anchor preserves
                        // Popover positioning/focus without another visible toolbar button.
                        .trigger(Button::new("markdown-table-picker-anchor").size_0())
                        .child(self.picker.clone()),
                )
            })
            .when_some(code, |row, language| {
                row.child(
                    Button::new("markdown-code-language")
                        .ghost()
                        .xsmall()
                        .label(t(L10nKey::MarkdownCodeLanguage))
                        .dropdown_menu(move |mut menu, _, cx| {
                            menu = menu
                                .action_context(code_editor.read(cx).focus_handle(cx))
                                .scrollable(true);
                            for value in markdown_code_languages() {
                                let checked = language == value.as_ref()
                                    || (language.is_empty() && value.as_ref() == "text");
                                let editor = code_editor.downgrade();
                                menu = menu.item(
                                    PopupMenuItem::new(value.clone()).checked(checked).on_click(
                                        move |_, window, cx| {
                                            if let Some(editor) = editor.upgrade() {
                                                editor.update(cx, |editor, cx| {
                                                    editor.set_caret_code_language(&value, cx);
                                                    editor.focus_handle(cx).focus(window, cx);
                                                });
                                            }
                                        },
                                    ),
                                );
                            }
                            menu.separator().item(command_item(
                                &code_editor,
                                L10nKey::MarkdownCodeSource,
                                |editor, _, cx| editor.reveal_caret_code_fence(cx),
                            ))
                        }),
                )
                .child(
                    Button::new("markdown-code-copy")
                        .ghost()
                        .xsmall()
                        .label(t(L10nKey::MarkdownCodeCopy))
                        .on_click(move |_, _, cx| {
                            copy_editor.update(cx, |editor, cx| editor.copy_caret_code(cx))
                        }),
                )
            })
    }
}

struct TablePicker {
    editor: WeakEntity<MarkdownEditor>,
    focus: FocusHandle,
    rows: Entity<InputState>,
    columns: Entity<InputState>,
    selected: (usize, usize),
    style: Option<&'static str>,
    revision: u64,
    selection: Range<usize>,
    _subscriptions: Vec<Subscription>,
}
impl gpui_kit::EventEmitter<gpui_kit::DismissEvent> for TablePicker {}
impl TablePicker {
    fn new(
        editor: WeakEntity<MarkdownEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rows = cx.new(|cx| InputState::new(window, cx).default_value("3"));
        let columns = cx.new(|cx| InputState::new(window, cx).default_value("3"));
        let subscriptions = vec![
            cx.observe(&rows, |_, _, cx| cx.notify()),
            cx.observe(&columns, |_, _, cx| cx.notify()),
        ];
        Self {
            editor,
            focus: cx.focus_handle(),
            rows,
            columns,
            selected: (3, 3),
            style: None,
            revision: 0,
            selection: 0..0,
            _subscriptions: subscriptions,
        }
    }
    fn reset(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.upgrade() {
            self.revision = editor.read(cx).document().read(cx).revision();
            self.selection = editor.read(cx).selected_range();
        }
        cx.notify();
    }
    fn dimensions(&self, cx: &App) -> Option<(usize, usize)> {
        let rows = self.rows.read(cx).value().parse::<usize>().ok()?;
        let columns = self.columns.read(cx).value().parse::<usize>().ok()?;
        ((1..=100).contains(&rows) && (1..=100).contains(&columns)).then_some((rows, columns))
    }
    fn insert(&mut self, rows: usize, columns: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.upgrade() {
            if editor.read(cx).document().read(cx).revision() != self.revision {
                return;
            }
            let style = self.style;
            editor.update(cx, |editor, cx| {
                editor.select_range(self.selection.clone(), cx);
                editor.insert_table_with_style(rows, columns, style, cx);
                editor.focus_handle(cx).focus(window, cx);
            });
            cx.emit(gpui_kit::DismissEvent);
        }
    }
}
impl Render for TablePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dimensions = self.dimensions(cx);
        let stale = self
            .editor
            .upgrade()
            .is_none_or(|editor| editor.read(cx).document().read(cx).revision() != self.revision);
        let selected = self.selected;
        let focus = self.focus.clone();
        let mut grid = v_flex().gap_1();
        for row in 1..=8 {
            let mut line = h_flex().gap_1();
            for column in 1..=8 {
                line =
                    line.child(
                        Button::new(SharedString::from(format!(
                            "markdown-table-size-{row}-{column}"
                        )))
                        .ghost()
                        .xsmall()
                        .label(format!("{row}×{column}"))
                        .selected(row <= selected.0 && column <= selected.1)
                        .disabled(stale)
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.insert(row, column, window, cx),
                        )),
                    );
            }
            grid = grid.child(line);
        }
        v_flex()
            .id("markdown-table-picker")
            .test_support()
            .track_focus(&focus)
            .gap_2()
            .p_2()
            .w_96()
            .on_key_down(
                cx.listener(move |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if !this.focus.is_focused(window) {
                        return;
                    }
                    match event.keystroke.key.as_str() {
                        "left" => this.selected.1 = this.selected.1.saturating_sub(1).max(1),
                        "right" => this.selected.1 = (this.selected.1 + 1).min(8),
                        "up" => this.selected.0 = this.selected.0.saturating_sub(1).max(1),
                        "down" => this.selected.0 = (this.selected.0 + 1).min(8),
                        "enter" => {
                            this.insert(this.selected.0, this.selected.1, window, cx);
                        }
                        "escape" => cx.emit(gpui_kit::DismissEvent),
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(t(L10nKey::MarkdownSlashTableHelp))
            .child(grid)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .child(t(L10nKey::MarkdownSlashRows))
                            .child(Input::new(&self.rows).id("markdown-table-rows").small()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .child(t(L10nKey::MarkdownSlashColumns))
                            .child(
                                Input::new(&self.columns)
                                    .id("markdown-table-columns")
                                    .small(),
                            ),
                    ),
            )
            .child(
                h_flex().gap_1().flex_wrap().children(
                    [
                        (L10nKey::EditorTableStyleGrid, None),
                        (L10nKey::EditorTableStyleStriped, Some("striped")),
                        (L10nKey::EditorTableStyleHeader, Some("header")),
                        (L10nKey::EditorTableStyleMinimal, Some("minimal")),
                    ]
                    .into_iter()
                    .map(|(label, style)| {
                        Button::new(SharedString::from(format!(
                            "markdown-table-style-{}",
                            style.unwrap_or("grid")
                        )))
                        .ghost()
                        .xsmall()
                        .label(t(label))
                        .selected(self.style == style)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.style = style;
                            cx.notify();
                        }))
                    }),
                ),
            )
            .when(dimensions.is_none(), |view| {
                view.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(t(L10nKey::MarkdownSlashTableInvalid)),
                )
            })
            .when(stale, |view| {
                view.child(
                    div()
                        .text_color(cx.theme().warning)
                        .child(t(L10nKey::EditorTableChanged)),
                )
            })
            .child(
                Button::new("markdown-table-insert-custom")
                    .small()
                    .label(t(L10nKey::MarkdownSlashCustomTable))
                    .disabled(dimensions.is_none() || stale)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some((rows, columns)) = this.dimensions(cx) {
                            this.insert(rows, columns, window, cx);
                        }
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::input::HighlightStyleResolver as _;
    use lyrel_ui_base::presentation::build_highlight_theme;
    use lyrel_ui_base::presets;

    fn builtin_theme(dark: bool) -> Arc<HighlightTheme> {
        let preset = presets::builtins()
            .into_iter()
            .find(|preset| preset.dark == dark)
            .expect("builtin preset for requested polarity");
        Arc::new(build_highlight_theme(&preset))
    }

    #[test]
    fn multiple_same_language_blocks_hit_cache_across_frames() {
        let theme = builtin_theme(true);
        let mut cache = MarkdownCodeHighlightCache::default();

        let block_a = "fn alpha() -> i32 { 1 }";
        let block_b = "fn beta() -> &'static str { \"two\" }";
        let block_c = "struct Gamma { value: usize }";

        // Frame 1: three distinct Rust code blocks populate the cache.
        let a1 = cache.highlight("rust", block_a, &theme);
        let b1 = cache.highlight("rs", block_b, &theme);
        let c1 = cache.highlight("rust", block_c, &theme);
        assert!(a1.iter().any(|(_, s)| s.color.is_some()));
        assert!(b1.iter().any(|(_, s)| s.color.is_some()));
        assert!(c1.iter().any(|(_, s)| s.color.is_some()));
        assert_eq!(cache.stats(), (0, 3));
        assert_eq!(cache.len(), 3);

        // Frame 2 & Frame 3: repeated renders reuse cached spans with zero re-parsing.
        for _ in 0..2 {
            assert_eq!(cache.highlight("rust", block_a, &theme), a1);
            assert_eq!(cache.highlight("rust", block_b, &theme), b1);
            assert_eq!(cache.highlight("rs", block_c, &theme), c1);
        }
        assert_eq!(cache.stats(), (6, 3));
    }

    #[test]
    fn tree_sitter_and_textmate_fallback_blocks_produce_themed_spans() {
        let theme = builtin_theme(true);
        let mut cache = MarkdownCodeHighlightCache::default();

        // Tree-sitter primary language.
        let rust = cache.highlight("rust", "let count = 42;", &theme);
        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        assert!(
            rust.iter()
                .any(|(r, s)| &("let count = 42;"[r.clone()]) == "let" && s.color == keyword_color),
            "expected Rust keyword `let` to match active HighlightTheme keyword color"
        );

        // TextMate fallback languages (Dockerfile and INI).
        let dockerfile = cache.highlight(
            "dockerfile",
            "FROM rust:1.85\nRUN cargo build --release\n",
            &theme,
        );
        assert!(
            dockerfile.iter().any(|(_, s)| s.color.is_some()),
            "expected Dockerfile fenced code block to highlight via TextMate fallback"
        );

        let ini = cache.highlight("ini", "[section]\nkey = value\n# comment\n", &theme);
        assert!(
            ini.iter().any(|(_, s)| s.color.is_some()),
            "expected INI fenced code block to highlight via TextMate fallback"
        );

        // Plain text produces no highlight spans and does not pollute cache.
        let plain = cache.highlight("text", "just plain text", &theme);
        assert!(plain.is_empty());
        assert_eq!(cache.len(), 3);
    }

    #[test]
    fn theme_switch_invalidates_cache_and_rehighlights_with_new_colors() {
        let dark_theme = builtin_theme(true);
        let light_theme = builtin_theme(false);
        let mut cache = MarkdownCodeHighlightCache::default();

        let source = "fn greet() { let msg = \"hello\"; }";
        let dark_spans = cache.highlight("rust", source, &dark_theme);
        assert_eq!(cache.stats(), (0, 1));

        // Same theme hits cache.
        assert_eq!(cache.highlight("rust", source, &dark_theme), dark_spans);
        assert_eq!(cache.stats(), (1, 1));

        // Switching to light theme clears the cache and re-highlights with light colors.
        let light_spans = cache.highlight("rust", source, &light_theme);
        assert_eq!(cache.stats(), (1, 2));
        assert_eq!(cache.len(), 1);

        let dark_kw = dark_theme.style("keyword").and_then(|s| s.color);
        let light_kw = light_theme.style("keyword").and_then(|s| s.color);
        assert_ne!(dark_kw, light_kw);
        assert!(
            light_spans
                .iter()
                .any(|(r, s)| &source[r.clone()] == "fn" && s.color == light_kw),
            "expected re-highlighted spans to use the new theme's keyword color"
        );
    }

    #[test]
    fn cache_enforces_lru_capacity_bound() {
        let theme = builtin_theme(true);
        let mut cache = MarkdownCodeHighlightCache::new(2);

        let a = "let a = 1;";
        let b = "let b = 2;";
        let c = "let c = 3;";

        cache.highlight("rust", a, &theme);
        cache.highlight("rust", b, &theme);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.stats(), (0, 2));

        // Touch `a` so `b` becomes least recently used.
        cache.highlight("rust", a, &theme);
        assert_eq!(cache.stats(), (1, 2));

        // Inserting `c` evicts `b`, keeping `a` and `c`.
        cache.highlight("rust", c, &theme);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.stats(), (1, 3));

        // `a` is still cached; `b` is a miss.
        cache.highlight("rust", a, &theme);
        assert_eq!(cache.stats(), (2, 3));
        cache.highlight("rust", b, &theme);
        assert_eq!(cache.stats(), (2, 4));
    }
}
