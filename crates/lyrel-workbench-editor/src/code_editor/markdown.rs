//! Zorite-derived editor 的工作台样式与原生消费者入口。文件生命周期保留在 buffers/saving。
use super::{BufferId, EditorPanelEvent, EditorPanelState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Context, Entity, Window};
pub use lyrel_markdown_editor::math::editor::view::SaveFormula;
use lyrel_markdown_editor::{AlertIcons, Labels, SyntaxStyle};
pub use lyrel_markdown_editor::{EditorState, bind_keys};
use lyrel_ui_base::host_ops::SharedHost;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};
use lyrel_ui_base::notification_history::NotificationWindowExt as _;
pub mod images;
pub mod links;
pub mod mermaid_host;
pub mod table_code;
pub mod writing;

pub fn configure(editor: &mut EditorState, cx: &mut Context<EditorState>) {
    // Reference document: 16px body, 1.45 line-height, H1/H2/H3 1.8/1.5/1.3.
    // Keep the native width fluid (no extra max-width); the shell owns zoom.
    editor.set_document_inset(1.75, 1.);
    editor.set_presentation_style_provider(syntax_style);
    let style = syntax_style(cx);
    editor.set_live_style(style.clone(), cx);
    editor.set_markdown_style(style, cx);
    editor.set_labels(labels(), cx);
    cx.observe_global::<lyrel_ui_base::config::Config>(|editor, cx| {
        editor.set_labels(labels(), cx);
        let style = syntax_style(cx);
        editor.set_live_style(style.clone(), cx);
        editor.set_markdown_style(style, cx);
    })
    .detach();
    writing::configure(editor, cx);
    mermaid_host::install(editor, cx);
    table_code::configure(editor, cx);
}

/// Creates a lightweight read-only WYSIWYG Markdown view backed by `lyrel-markdown-editor`
/// for inline TSP `lyrel.markdown` surfaces (ADR-0012).
pub fn new_readonly_markdown_view(text: &str, cx: &mut App) -> Entity<EditorState> {
    use gpui_kit::AppContext as _;

    let document = cx.new(|_| {
        lyrel_markdown_editor::Document::new(
            text.to_owned(),
            lyrel_document::text::TextFormat::default(),
        )
    });
    cx.new(|cx| {
        let mut view = EditorState::for_document(document, cx);
        view.set_document_inset(0.5, 0.25);
        view.set_presentation_style_provider(syntax_style);
        let style = syntax_style(cx);
        view.set_live_style(style.clone(), cx);
        view.set_markdown_style(style, cx);
        view.set_labels(labels(), cx);
        view.set_soft_wrap(true, cx);
        view
    })
}

fn syntax_style(cx: &App) -> SyntaxStyle {
    let theme = cx.theme();
    let mut style = SyntaxStyle::default();
    style.marker = theme.muted_foreground;
    style.code = theme.foreground;
    style.code_bg = theme.muted;
    style.link = theme.link;
    style.tag = theme.link;
    style.quote = theme.muted_foreground;
    style.alert_note = theme.info;
    style.alert_tip = theme.success;
    style.alert_important = theme.primary;
    style.alert_warning = theme.warning;
    style.alert_caution = theme.danger;
    let mut icons = AlertIcons::default();
    icons.note = "stock/icons/info.svg".into();
    icons.tip = "stock/icons/lightbulb.svg".into();
    icons.important = "stock/icons/circle-alert.svg".into();
    icons.warning = "stock/icons/triangle-alert.svg".into();
    icons.caution = "stock/icons/octagon-alert.svg".into();
    style.alert_icons = Some(icons);
    style.rule = theme.border;
    style.mark_bg = theme.warning.opacity(0.2);
    style.popover_bg = theme.popover;
    style.popover_border = theme.border;
    style.popover_fg = theme.popover_foreground;
    style.popover_hover = theme.list_hover;
    style.popover_divider = theme.border;
    style.popover_danger = theme.danger;
    style.mono = gpui_kit::Font {
        family: lyrel_ui_base::presentation::editor_font_family(cx),
        ..Default::default()
    };
    style
}

fn labels() -> Labels {
    let mut labels = Labels::default();
    labels.cut = t(L10nKey::AppMenuCut).into();
    labels.copy = t(L10nKey::AppMenuCopy).into();
    labels.copy_as_markdown = t(L10nKey::MarkdownCopyAsMarkdown).into();
    labels.paste = t(L10nKey::AppMenuPaste).into();
    labels.code_copy = t(L10nKey::MarkdownCodeCopy).into();
    labels.math_copy = t(L10nKey::EditorFormulaCopyLatex).into();
    labels.turn_into = t(L10nKey::MarkdownTurnInto).into();
    labels.text = t(L10nKey::MarkdownBlockParagraph).into();
    labels.heading_1 = t(L10nKey::MarkdownBlockHeading1).into();
    labels.heading_2 = t(L10nKey::MarkdownBlockHeading2).into();
    labels.heading_3 = t(L10nKey::MarkdownBlockHeading3).into();
    labels.bulleted_list = t(L10nKey::MarkdownBlockBullet).into();
    labels.numbered_list = t(L10nKey::MarkdownBlockNumbered).into();
    labels.todo = t(L10nKey::MarkdownBlockTask).into();
    labels.quote = t(L10nKey::MarkdownBlockQuote).into();
    labels.callout = t(L10nKey::MarkdownBlockCallout).into();
    labels.code_block = t(L10nKey::MarkdownBlockCode).into();
    labels.math_block = t(L10nKey::MarkdownBlockMath).into();
    labels.insert_row_above = t(L10nKey::EditorTableInsertRowBefore).into();
    labels.insert_row_below = t(L10nKey::EditorTableInsertRowAfter).into();
    labels.duplicate_row = t(L10nKey::EditorTableDuplicateRow).into();
    labels.insert_column_left = t(L10nKey::EditorTableInsertColumnBefore).into();
    labels.insert_column_right = t(L10nKey::EditorTableInsertColumnAfter).into();
    labels.align_left = t(L10nKey::EditorTableAlignLeft).into();
    labels.align_center = t(L10nKey::EditorTableAlignCenter).into();
    labels.align_right = t(L10nKey::EditorTableAlignRight).into();
    labels.grid_style = t(L10nKey::EditorTableStyleGrid).into();
    labels.striped_style = t(L10nKey::EditorTableStyleStriped).into();
    labels.header_style = t(L10nKey::EditorTableStyleHeader).into();
    labels.minimal_style = t(L10nKey::EditorTableStyleMinimal).into();
    labels.delete_row = t(L10nKey::EditorTableDeleteRow).into();
    labels.delete_column = t(L10nKey::EditorTableDeleteColumn).into();
    labels.delete_table = t(L10nKey::EditorTableDeleteTable).into();
    labels.edit_properties = t(L10nKey::MarkdownEditProperties).into();
    labels.delete_property = t(L10nKey::MarkdownDeleteProperty).into();
    labels.delete_image = t(L10nKey::MarkdownDeleteImage).into();
    labels
}

impl EditorPanelState {
    /// A Markdown link was activated in one of this panel's presentations.
    ///
    /// Resolution stays document-local: external URLs go to the browser and a
    /// same-document anchor selects in place. A file destination is a
    /// cross-panel intent — the panel emits [`EditorPanelEvent::FollowLink`]
    /// and the shell (`ui::app::editor_links`) finds the presentation's tab
    /// and group, decodes any anchor on the owning Host, and opens it there.
    /// The origin document's revision rides along so a completion that lands
    /// after the buffer moved on is dropped by the open's own epoch guards.
    pub fn follow_link(
        &mut self,
        id: BufferId,
        source: &Entity<EditorState>,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.buffers.get(id) else {
            return;
        };
        let host: SharedHost = file.host.clone();
        let path = file.untitled.is_none().then(|| file.path.clone());
        let revision = source.read(cx).document().read(cx).revision();
        let target = match links::resolve(&*host, path.as_deref(), raw) {
            Ok(target) => target,
            Err(reason) => {
                window.notify_app(
                    t_fmt(L10nKey::MarkdownLinkOpenFailed, &[("reason", t(reason))]),
                    cx,
                );
                return;
            }
        };
        let (path, anchor) = match target {
            links::Target::External(url) => {
                lyrel_ui_base::external_link::open_external_link(
                    url.as_str(),
                    lyrel_ui_base::external_link::ExternalLinkSource::Markdown,
                    window,
                    cx,
                );
                return;
            }
            links::Target::Anchor(anchor) => {
                let position = links::anchor_position(source.read(cx).text(), &anchor);
                if let Some(position) = position {
                    let offset = source.read(cx).offset_for_line_column(
                        position.line as usize,
                        position.character as usize,
                    );
                    source.update(cx, |view, cx| view.select_range(offset..offset, cx));
                } else {
                    window.notify_app(t(L10nKey::MarkdownLinkAnchorNotFound), cx);
                }
                return;
            }
            links::Target::File(path, anchor) => (path, anchor),
        };
        cx.emit(EditorPanelEvent::FollowLink {
            buffer: id,
            source: source.entity_id(),
            host,
            path,
            anchor,
            revision,
        });
    }
}
