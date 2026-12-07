//! gpui-component's editor hooks, answered by a language server.
//!
//! One [`LspProvider`] per buffer, installed into the buffer's
//! `EditorState::lsp_mut()` while the buffer has a server and taken out when it
//! stops having one. Every request carries positions through
//! [`super::convert`]: gpui-component counts columns in chars, a server in
//! UTF-16 units.
//!
//! The completion, hover and definition hooks run inside the buffer's own
//! update, so they must not read the buffer: the text they need is handed in.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::Result;
use gpui_kit::component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, DocumentColorProvider,
    DocumentRangeSemanticTokensProvider, EditorState, HoverProvider,
};
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{App, AppContext as _, Entity, SharedString, Task, WeakEntity, Window};
use lsp_types::{
    CodeAction, CodeActionOrCommand, ColorInformation, CompletionContext, CompletionResponse,
    CompletionTextEdit, CompletionTriggerKind, InsertTextFormat, LocationLink, SemanticToken,
    SemanticTokenType, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensRangeResult, SemanticTokensResult,
    SemanticTokensServerCapabilities,
};
use lyrel_foundation::core::lsp::SemanticTokensMode;
use lyrel_host::HostId;
use lyrel_ui_base::syntax_palette::SYNTAX_SLOTS;

use super::convert::{self, Encoding};
use super::{DocContext, Freshen, LspCapability, LspStore};
use crate::code_editor::BufferId;
use crate::code_editor::EditorPanelState;

/// Bound the visible menu only after matching and server ordering, so a useful
/// candidate beyond the first page of an unfiltered response is not discarded.
const MAX_COMPLETIONS: usize = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DecodedSemanticToken {
    line: u32,
    start_char: u32,
    length_chars: u32,
    theme_slot: u32,
    modifiers: u32,
}

#[derive(Clone)]
struct CachedFullSemanticTokens {
    server_id: String,
    version: i32,
    epoch: u64,
    tokens: Vec<DecodedSemanticToken>,
}

pub struct LspProvider {
    /// Every open buffer's text when the code-action menu was last filled:
    /// an action picked from it is applied only if what it edits is
    /// unchanged since.
    actions_baseline: std::cell::RefCell<Option<HashMap<PathBuf, Rope>>>,
    /// Maps each displayed code-action title to `(server_id, original_title)`
    /// so `perform_code_action` routes resolve/execute back to the originating
    /// server in multi-server workspaces.
    action_sources: std::sync::Arc<std::sync::Mutex<HashMap<String, (String, String)>>>,
    /// Cached decoded full-document semantic tokens for servers that only
    /// support `textDocument/semanticTokens/full`.
    full_semantic_cache: std::sync::Arc<std::sync::Mutex<Option<CachedFullSemanticTokens>>>,
    host_id: HostId,
    path: PathBuf,
    /// The buffer this provider serves — always the document's owner.
    buffer: BufferId,
    app: WeakEntity<EditorPanelState>,
}

pub fn install(
    buffer: BufferId,
    host_id: HostId,
    input: &Entity<EditorState>,
    popups: &Entity<super::popups::EditorPopups>,
    path: &Path,
    app: WeakEntity<EditorPanelState>,
    cx: &mut App,
) {
    let provider = Rc::new(LspProvider {
        actions_baseline: Default::default(),
        action_sources: Default::default(),
        full_semantic_cache: Default::default(),
        host_id,
        path: path.to_path_buf(),
        buffer,
        app,
    });
    popups.update(cx, |popups, cx| {
        popups.set_provider(Some(provider.clone()), cx)
    });
    input.update(cx, |state, cx| {
        let lsp = state.lsp_mut();
        // Resolution, import edits and completion commands are app-owned.
        lsp.completion_provider = None;
        lsp.hover_provider = Some(provider.clone());
        lsp.definition_provider = Some(provider.clone());
        lsp.semantic_tokens_provider = Some(provider.clone());
        lsp.document_color_provider = Some(provider.clone());
        let definition = provider.clone();
        lsp.show_document = Some(Rc::new(move |params, window, cx| {
            definition.open_document(params, window, cx)
        }));
        lsp.code_action_providers = vec![provider];
        state.refresh(cx);
    });
}

pub fn uninstall(input: &Entity<EditorState>, cx: &mut App) {
    input.update(cx, |state, cx| {
        *state.lsp_mut() = gpui_kit::component::input::Lsp::default();
        cx.notify();
    });
}

impl LspProvider {
    fn context_for(
        &self,
        cap: LspCapability,
        sync: Freshen<'_>,
        window: &Window,
        cx: &mut App,
    ) -> Option<DocContext> {
        LspStore::context_for_capability(
            self.host_id,
            &self.path,
            self.buffer,
            cap,
            sync,
            Some(window.window_handle()),
            cx,
        )
    }

    pub fn resolve_completion(
        &self,
        item: lsp_types::CompletionItem,
        text: &Rope,
        cx: &mut App,
    ) -> Task<Result<lsp_types::CompletionItem>> {
        let Some(doc) = LspStore::context_for_capability(
            self.host_id,
            &self.path,
            self.buffer,
            LspCapability::Completion,
            Freshen::Skip,
            None,
            cx,
        ) else {
            return Task::ready(Err(anyhow::anyhow!(
                "language server document is no longer available"
            )));
        };
        let resolvable = doc
            .caps
            .completion_provider
            .as_ref()
            .is_some_and(|c| c.resolve_provider == Some(true));
        let converted = completion_to_editor(item.clone(), text, doc.encoding);
        if !resolvable {
            return Task::ready(Ok(converted));
        }
        let request = doc
            .client
            .request::<lsp_types::request::ResolveCompletionItem>(item.clone());
        let text = text.clone();
        let encoding = doc.encoding;
        cx.background_spawn(async move {
            Ok(match request.await {
                Ok(resolved) => merge_resolved(converted, resolved, &text, encoding),
                Err(e) => {
                    log::debug!("lsp: completionItem/resolve: {e:#}");
                    converted
                }
            })
        })
    }

    pub fn execute_completion_command(
        &self,
        command: lsp_types::Command,
        text: &Rope,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let Some(doc) = LspStore::context_for_capability(
            self.host_id,
            &self.path,
            self.buffer,
            LspCapability::Completion,
            Freshen::Text(text),
            None,
            cx,
        ) else {
            return Task::ready(Err(anyhow::anyhow!(
                "language server document is no longer available"
            )));
        };
        let request = doc.client.request::<lsp_types::request::ExecuteCommand>(
            lsp_types::ExecuteCommandParams {
                command: command.command,
                arguments: command.arguments.unwrap_or_default(),
                work_done_progress_params: Default::default(),
            },
        );
        cx.background_spawn(async move { request.await.map(|_| ()) })
    }
}

fn not_available<T: Default + Send + 'static>() -> Task<Result<T>> {
    Task::ready(Ok(T::default()))
}

impl CompletionProvider for LspProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let Some(doc) =
            self.context_for(LspCapability::Completion, Freshen::Text(text), window, cx)
        else {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        };
        // Read the preceding scalar at the byte cursor, independently of the
        // server's negotiated position encoding.
        let before = text.chars_at(offset).reversed().next();
        let triggers = LspStore::completion_triggers(self.host_id, &self.path, cx);
        let context = match before.map(String::from) {
            Some(c)
                if trigger.trigger_kind == CompletionTriggerKind::TRIGGER_CHARACTER
                    && triggers.contains(&c) =>
            {
                CompletionContext {
                    trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
                    trigger_character: Some(c),
                }
            }
            _ => CompletionContext {
                trigger_kind: CompletionTriggerKind::INVOKED,
                trigger_character: None,
            },
        };
        let params = lsp_types::CompletionParams {
            text_document_position: lsp_types::TextDocumentPositionParams::new(
                lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                convert::offset_to_lsp(text, offset, doc.encoding),
            ),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: Some(context),
        };
        let request = doc.client.request::<lsp_types::request::Completion>(params);
        let text = text.clone();
        let encoding = doc.encoding;
        cx.background_spawn(async move {
            let items = match request.await? {
                Some(CompletionResponse::Array(items)) => items,
                Some(CompletionResponse::List(list)) => list.items,
                None => Vec::new(),
            };
            let items = matching_completions(items, &text, offset, encoding);
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, cx: &mut App) -> bool {
        let Some(last) = new_text.chars().last() else {
            return false;
        };
        if last.is_alphanumeric() || last == '_' {
            return true;
        }
        LspStore::completion_triggers(self.host_id, &self.path, cx).contains(&last.to_string())
    }
}

/// Keep protocol items untouched for resolve; only inspect their ranges here.
/// Each item's edit start defines its filter prefix, falling back to the word
/// at the actual request cursor when the server does not provide an edit.
fn matching_completions(
    mut items: Vec<lsp_types::CompletionItem>,
    text: &Rope,
    cursor: usize,
    encoding: Encoding,
) -> Vec<lsp_types::CompletionItem> {
    let fallback = completion_prefix_start(text, cursor);
    let point = text.offset_to_point(cursor);
    let line = text.slice_line(point.row).to_string();
    let line_start = cursor - point.column;
    let position = lsp_types::Position::new(
        point.row as u32,
        convert::column_of_byte(&line, point.column, encoding),
    );
    items.retain(|item| {
        let range = match &item.text_edit {
            Some(CompletionTextEdit::Edit(edit)) => Some(edit.range),
            Some(CompletionTextEdit::InsertAndReplace(edit)) => Some(edit.insert),
            None => None,
        };
        let start = range
            .filter(|range| {
                range.start.line == position.line
                    && range.end.line == position.line
                    && range.start <= position
                    && position <= range.end
            })
            .map(|range| {
                line_start + convert::byte_of_column(&line, range.start.character, encoding)
            })
            .unwrap_or(fallback);
        let mut candidate = item
            .filter_text
            .as_ref()
            .unwrap_or(&item.label)
            .chars()
            .flat_map(char::to_lowercase);
        // Match a case-insensitive subsequence, preserving server fuzzy and
        // camelCase candidates without allocating a string per candidate.
        text.chars_at(start)
            .scan(start, |at, ch| {
                if *at >= cursor {
                    return None;
                }
                *at += ch.len_utf8();
                Some(ch)
            })
            .flat_map(char::to_lowercase)
            .all(|ch| candidate.by_ref().any(|next| next == ch))
    });
    items.sort_by(|a, b| {
        a.sort_text
            .as_ref()
            .unwrap_or(&a.label)
            .cmp(b.sort_text.as_ref().unwrap_or(&b.label))
    });
    items.truncate(MAX_COMPLETIONS);
    items
}

pub fn completion_prefix_start(text: &Rope, cursor: usize) -> usize {
    cursor
        - text
            .chars_at(cursor)
            .reversed()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
            .map(char::len_utf8)
            .sum::<usize>()
}

/// A completion item as the editor's menu can insert it: ranges in editor
/// columns, snippets flattened to plain text.
pub fn completion_to_editor(
    mut item: lsp_types::CompletionItem,
    text: &Rope,
    encoding: Encoding,
) -> lsp_types::CompletionItem {
    let snippet = item.insert_text_format == Some(InsertTextFormat::SNIPPET);
    if snippet {
        item.insert_text = item.insert_text.map(|t| convert::snippet_to_plain(&t));
        item.insert_text_format = Some(InsertTextFormat::PLAIN_TEXT);
    }
    item.text_edit = item.text_edit.map(|edit| match edit {
        CompletionTextEdit::Edit(mut e) => {
            e.range = convert::range_to_editor(text, e.range, encoding);
            if snippet {
                e.new_text = convert::snippet_to_plain(&e.new_text);
            }
            CompletionTextEdit::Edit(e)
        }
        // Declined in the client capabilities, but a server may send one
        // anyway: replacing is what accepting a completion does here.
        CompletionTextEdit::InsertAndReplace(e) => CompletionTextEdit::Edit(lsp_types::TextEdit {
            range: convert::range_to_editor(text, e.replace, encoding),
            new_text: if snippet {
                convert::snippet_to_plain(&e.new_text)
            } else {
                e.new_text
            },
        }),
    });
    item.additional_text_edits = item
        .additional_text_edits
        .map(|edits| additional_edits_to_editor(edits, text, encoding));
    item
}

fn additional_edits_to_editor(
    edits: Vec<lsp_types::TextEdit>,
    text: &Rope,
    encoding: Encoding,
) -> Vec<lsp_types::TextEdit> {
    edits
        .into_iter()
        .map(|e| lsp_types::TextEdit {
            range: convert::range_to_editor(text, e.range, encoding),
            new_text: e.new_text,
        })
        .collect()
}

/// Adds resolution-only fields to an item already converted to editor columns.
///
/// The server receives the original protocol item. Keep the converted primary
/// edit rather than converting its echoed range again; only newly resolved
/// additional edits still need protocol-to-editor conversion. Callers cache
/// this result and must not pass it back through `resolve_completion`.
pub fn merge_resolved(
    mut item: lsp_types::CompletionItem,
    resolved: lsp_types::CompletionItem,
    text: &Rope,
    encoding: Encoding,
) -> lsp_types::CompletionItem {
    item.documentation = resolved.documentation.or(item.documentation);
    item.detail = resolved.detail.or(item.detail);
    item.command = resolved.command.or(item.command);
    item.additional_text_edits = Some(
        resolved
            .additional_text_edits
            .map(|edits| additional_edits_to_editor(edits, text, encoding))
            .or(item.additional_text_edits)
            .unwrap_or_default(),
    );
    item
}

impl HoverProvider for LspProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        let Some(doc) = self.context_for(LspCapability::Hover, Freshen::Text(text), window, cx)
        else {
            return not_available();
        };
        let params = lsp_types::HoverParams {
            text_document_position_params: lsp_types::TextDocumentPositionParams::new(
                lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                convert::offset_to_lsp(text, offset, doc.encoding),
            ),
            work_done_progress_params: Default::default(),
        };
        let request = doc
            .client
            .request::<lsp_types::request::HoverRequest>(params);
        let text = text.clone();
        let encoding = doc.encoding;
        cx.background_spawn(async move {
            let Some(mut hover) = request.await? else {
                return Ok(None);
            };
            if hover_is_empty(&hover.contents) {
                return Ok(None);
            }
            hover.range = hover
                .range
                .map(|r| convert::range_to_editor(&text, r, encoding));
            hover.contents = fence_language_strings(hover.contents);
            Ok(Some(hover))
        })
    }
}

fn hover_is_empty(contents: &lsp_types::HoverContents) -> bool {
    use lsp_types::{HoverContents, MarkedString};
    let blank = |m: &MarkedString| match m {
        MarkedString::String(s) => s.trim().is_empty(),
        MarkedString::LanguageString(l) => l.value.trim().is_empty(),
    };
    match contents {
        HoverContents::Scalar(m) => blank(m),
        HoverContents::Array(a) => a.iter().all(blank),
        HoverContents::Markup(m) => m.value.trim().is_empty(),
    }
}

/// The popover renders Markdown and shows a bare `{ language, value }` pair as
/// plain text; as a fenced block it gets its code styling.
fn fence_language_strings(contents: lsp_types::HoverContents) -> lsp_types::HoverContents {
    use lsp_types::{HoverContents, MarkedString};
    let fence = |m: MarkedString| match m {
        MarkedString::LanguageString(l) => {
            MarkedString::String(format!("```{}\n{}\n```", l.language, l.value))
        }
        other => other,
    };
    match contents {
        HoverContents::Scalar(m) => HoverContents::Scalar(fence(m)),
        HoverContents::Array(a) => HoverContents::Array(a.into_iter().map(fence).collect()),
        markup => markup,
    }
}

impl DefinitionProvider for LspProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<LocationLink>>> {
        let Some(doc) =
            self.context_for(LspCapability::Definition, Freshen::Text(text), window, cx)
        else {
            return not_available();
        };
        let request = definition_request(&doc, text, offset);
        let text = text.clone();
        let encoding = doc.encoding;
        cx.background_spawn(async move {
            let mut links = request.await?;
            // Only the origin is in this buffer; the target is converted when
            // it is followed, against the file it is in.
            for link in &mut links {
                link.origin_selection_range = link
                    .origin_selection_range
                    .map(|r| convert::range_to_editor(&text, r, encoding));
            }
            Ok(links)
        })
    }
}

impl LspProvider {
    fn open_document(
        &self,
        params: &lsp_types::ShowDocumentParams,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let doc = LspStore::context(
            self.host_id,
            &self.path,
            self.buffer,
            Freshen::Skip,
            None,
            cx,
        );
        let separator = doc
            .as_ref()
            .map(|d| d.host.separator())
            .unwrap_or(std::path::MAIN_SEPARATOR);
        let Some(path) = super::uri_to_path_for_host(&params.uri, separator) else {
            // An `http:` target and the like: gpui-component opens it.
            return false;
        };
        let position = params
            .selection
            .map(|range| range.start)
            .unwrap_or_default();
        let (encoding, host) = match doc {
            Some(d) => (d.encoding, Some(d.host)),
            None => (Encoding::default(), None),
        };
        let app = self.app.clone();
        // Deferred: this runs inside the buffer's update, and opening a file
        // — even this same one — updates buffers.
        window.defer(cx, move |window, cx| {
            let _ = app.update(cx, |app, cx| {
                app.lsp_open_location(host, path, position, encoding, window, cx)
            });
        });
        true
    }
}

/// `textDocument/definition` at `offset`, answered as location links
/// whatever shape the server replied in.
pub fn definition_request(
    doc: &DocContext,
    text: &Rope,
    offset: usize,
) -> impl std::future::Future<Output = Result<Vec<LocationLink>>> + use<> {
    goto_request::<lsp_types::request::GotoDefinition>(
        doc,
        doc.caps.definition_provider.is_some(),
        text,
        offset,
    )
}

/// `textDocument/typeDefinition` at `offset`, answered as location links
/// whatever shape the server replied in.
pub fn type_definition_request(
    doc: &DocContext,
    text: &Rope,
    offset: usize,
) -> impl std::future::Future<Output = Result<Vec<LocationLink>>> + use<> {
    goto_request::<lsp_types::request::GotoTypeDefinition>(
        doc,
        doc.caps.type_definition_provider.is_some(),
        text,
        offset,
    )
}

/// `textDocument/implementation` at `offset`, answered as location links
/// whatever shape the server replied in.
pub fn implementation_request(
    doc: &DocContext,
    text: &Rope,
    offset: usize,
) -> impl std::future::Future<Output = Result<Vec<LocationLink>>> + use<> {
    goto_request::<lsp_types::request::GotoImplementation>(
        doc,
        doc.caps.implementation_provider.is_some(),
        text,
        offset,
    )
}

fn goto_request<R>(
    doc: &DocContext,
    supported: bool,
    text: &Rope,
    offset: usize,
) -> impl std::future::Future<Output = Result<Vec<LocationLink>>> + use<R>
where
    R: lsp_types::request::Request<
            Params = lsp_types::GotoDefinitionParams,
            Result = Option<lsp_types::GotoDefinitionResponse>,
        >,
{
    let params = lsp_types::GotoDefinitionParams {
        text_document_position_params: lsp_types::TextDocumentPositionParams::new(
            lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
            convert::offset_to_lsp(text, offset, doc.encoding),
        ),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let request = doc.client.request::<R>(params);
    async move {
        if !supported {
            return Ok(Vec::new());
        }
        use lsp_types::GotoDefinitionResponse as Rsp;
        let to_link = |l: lsp_types::Location| LocationLink {
            origin_selection_range: None,
            target_uri: l.uri,
            target_range: l.range,
            target_selection_range: l.range,
        };
        Ok(match request.await? {
            Some(Rsp::Scalar(l)) => vec![to_link(l)],
            Some(Rsp::Array(ls)) => ls.into_iter().map(to_link).collect(),
            Some(Rsp::Link(links)) => links,
            None => Vec::new(),
        })
    }
}

/// Map an LSP semantic token type name onto one of `gpui-kit`'s 41
/// `SyntaxColors` slot names (derived from every Lyrel theme).
pub fn map_lsp_semantic_token_type(server_type: &str) -> Option<&'static str> {
    let mapped = match server_type {
        "namespace" | "type" | "class" | "interface" | "struct" | "typeParameter"
        | "builtinType" | "concept" => "type",
        "enum" => "enum",
        "enumMember" => "variant",
        "parameter" | "variable.parameter" | "selfKeyword" | "selfTypeKeyword" => {
            "variable.special"
        }
        "variable" => "variable",
        "property" => "property",
        "event" | "function" | "method" => "function",
        "macro" => "preproc",
        "keyword" | "modifier" => "keyword",
        "comment" => "comment",
        "string" => "string",
        "number" => "number",
        "regexp" => "string.regex",
        "operator" => "operator",
        "decorator" | "attribute" => "attribute",
        "lifetime" | "label" => "label",
        "boolean" => "boolean",
        "constant" | "const" => "constant",
        "constructor" => "constructor",
        "punctuation" => "punctuation",
        "bracket" => "punctuation.bracket",
        "escapeSequence" => "string.escape",
        "formatSpecifier" => "string.special",
        other => {
            return SYNTAX_SLOTS
                .iter()
                .copied()
                .find(|slot| *slot == other)
                .or_else(|| {
                    let (base, _) = other.split_once('.')?;
                    map_lsp_semantic_token_type(base)
                });
        }
    };
    Some(mapped)
}

fn theme_slot_index(slot: &str) -> Option<u32> {
    SYNTAX_SLOTS
        .iter()
        .position(|s| *s == slot)
        .map(|i| i as u32)
}

fn semantic_tokens_options(caps: &lsp_types::ServerCapabilities) -> Option<&SemanticTokensOptions> {
    match caps.semantic_tokens_provider.as_ref()? {
        SemanticTokensServerCapabilities::SemanticTokensOptions(opts) => Some(opts),
        SemanticTokensServerCapabilities::SemanticTokensRegistrationOptions(reg) => {
            Some(&reg.semantic_tokens_options)
        }
    }
}

fn decode_and_remap_semantic_tokens(
    raw: &[SemanticToken],
    server_legend: &[SemanticTokenType],
    text: &Rope,
    encoding: Encoding,
) -> Vec<DecodedSemanticToken> {
    let slot_for_server_index: Vec<Option<u32>> = server_legend
        .iter()
        .map(|ty| map_lsp_semantic_token_type(ty.as_str()).and_then(theme_slot_index))
        .collect();

    let mut out = Vec::with_capacity(raw.len());
    let mut line: u32 = 0;
    let mut col: u32 = 0;
    for tok in raw {
        if tok.delta_line > 0 {
            line = line.saturating_add(tok.delta_line);
            col = tok.delta_start;
        } else {
            col = col.saturating_add(tok.delta_start);
        }
        let Some(Some(theme_slot)) = slot_for_server_index.get(tok.token_type as usize) else {
            continue;
        };
        let start = convert::lsp_to_editor(text, lsp_types::Position::new(line, col), encoding);
        let end = convert::lsp_to_editor(
            text,
            lsp_types::Position::new(line, col.saturating_add(tok.length)),
            encoding,
        );
        let length_chars = end.character.saturating_sub(start.character);
        if length_chars == 0 {
            continue;
        }
        out.push(DecodedSemanticToken {
            line: start.line,
            start_char: start.character,
            length_chars,
            theme_slot: *theme_slot,
            modifiers: tok.token_modifiers_bitset,
        });
    }
    out
}

fn encode_semantic_tokens_for_range(
    tokens: &[DecodedSemanticToken],
    text: &Rope,
    range: Range<usize>,
) -> SemanticTokens {
    let start_pos = text.offset_to_position(range.start.min(text.len()));
    let end_pos = text.offset_to_position(range.end.min(text.len()));

    let mut data = Vec::new();
    let mut prev_line: u32 = 0;
    let mut prev_start: u32 = 0;
    for tok in tokens {
        let tok_start = lsp_types::Position::new(tok.line, tok.start_char);
        let tok_end =
            lsp_types::Position::new(tok.line, tok.start_char.saturating_add(tok.length_chars));
        if tok_end <= start_pos || tok_start >= end_pos {
            continue;
        }
        let delta_line = tok.line.saturating_sub(prev_line);
        let delta_start = if delta_line == 0 {
            tok.start_char.saturating_sub(prev_start)
        } else {
            tok.start_char
        };
        prev_line = tok.line;
        prev_start = tok.start_char;
        data.push(SemanticToken {
            delta_line,
            delta_start,
            length: tok.length_chars,
            token_type: tok.theme_slot,
            token_modifiers_bitset: tok.modifiers,
        });
    }
    SemanticTokens {
        result_id: None,
        data,
    }
}

impl DocumentRangeSemanticTokensProvider for LspProvider {
    fn legend(&self) -> SemanticTokensLegend {
        SemanticTokensLegend {
            token_types: SYNTAX_SLOTS
                .iter()
                .map(|slot| SemanticTokenType::new(slot))
                .collect(),
            token_modifiers: Vec::new(),
        }
    }

    fn semantic_tokens(
        &self,
        text: &Rope,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<SemanticTokens>> {
        let enabled = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map(|c| c.editor_semantic_tokens != SemanticTokensMode::Off)
            .unwrap_or(true);
        if !enabled {
            *self.full_semantic_cache.lock().unwrap() = None;
            return Task::ready(Ok(SemanticTokens::default()));
        }

        let Some(doc) = self.context_for(
            LspCapability::SemanticTokens,
            Freshen::Text(text),
            window,
            cx,
        ) else {
            return Task::ready(Ok(SemanticTokens::default()));
        };
        let Some(opts) = semantic_tokens_options(&doc.caps) else {
            return Task::ready(Ok(SemanticTokens::default()));
        };
        let supports_range = opts.range == Some(true);
        let supports_full = matches!(
            opts.full,
            Some(SemanticTokensFullOptions::Bool(true) | SemanticTokensFullOptions::Delta { .. })
        );
        let server_legend = opts.legend.token_types.clone();

        if supports_range {
            let lsp_range = convert::offsets_to_lsp_range(text, range.clone(), doc.encoding);
            let params = lsp_types::SemanticTokensRangeParams {
                text_document: lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                range: lsp_range,
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };
            let request = doc
                .client
                .request::<lsp_types::request::SemanticTokensRangeRequest>(params);
            let text = text.clone();
            let encoding = doc.encoding;
            return cx.background_spawn(async move {
                let raw = match request.await? {
                    Some(SemanticTokensRangeResult::Tokens(t)) => t.data,
                    Some(SemanticTokensRangeResult::Partial(p)) => p.data,
                    None => Vec::new(),
                };
                let decoded =
                    decode_and_remap_semantic_tokens(&raw, &server_legend, &text, encoding);
                Ok(encode_semantic_tokens_for_range(&decoded, &text, range))
            });
        }

        if !supports_full {
            return Task::ready(Ok(SemanticTokens::default()));
        }

        // Reuse cached full-document semantic tokens when server, document version,
        // and refresh epoch all match.
        {
            let guard = self.full_semantic_cache.lock().unwrap();
            if let Some(cached) = guard.as_ref()
                && cached.server_id == doc.server_id
                && cached.version == doc.version
                && cached.epoch == doc.semantic_tokens_epoch
            {
                return Task::ready(Ok(encode_semantic_tokens_for_range(
                    &cached.tokens,
                    text,
                    range,
                )));
            }
        }

        let params = lsp_types::SemanticTokensParams {
            text_document: lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let request = doc
            .client
            .request::<lsp_types::request::SemanticTokensFullRequest>(params);
        let text = text.clone();
        let encoding = doc.encoding;
        let cache = self.full_semantic_cache.clone();
        let server_id = doc.server_id.clone();
        let version = doc.version;
        let epoch = doc.semantic_tokens_epoch;
        cx.background_spawn(async move {
            let raw = match request.await? {
                Some(SemanticTokensResult::Tokens(t)) => t.data,
                Some(SemanticTokensResult::Partial(p)) => p.data,
                None => Vec::new(),
            };
            let decoded = decode_and_remap_semantic_tokens(&raw, &server_legend, &text, encoding);
            let encoded = encode_semantic_tokens_for_range(&decoded, &text, range);
            *cache.lock().unwrap() = Some(CachedFullSemanticTokens {
                server_id,
                version,
                epoch,
                tokens: decoded,
            });
            Ok(encoded)
        })
    }
}

impl DocumentColorProvider for LspProvider {
    fn document_colors(
        &self,
        text: &Rope,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<ColorInformation>>> {
        let Some(doc) = self.context_for(
            LspCapability::DocumentColor,
            Freshen::Text(text),
            window,
            cx,
        ) else {
            return not_available();
        };
        let params = lsp_types::DocumentColorParams {
            text_document: lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let request = doc
            .client
            .request::<lsp_types::request::DocumentColor>(params);
        let text = text.clone();
        let encoding = doc.encoding;
        cx.background_spawn(async move {
            let mut colors = request.await?;
            for info in &mut colors {
                info.range = convert::range_to_editor(&text, info.range, encoding);
            }
            Ok(colors)
        })
    }
}

impl CodeActionProvider for LspProvider {
    fn id(&self) -> SharedString {
        "lsp".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let text = state.read(cx).text().clone();
        let docs = LspStore::contexts_for_capability(
            self.host_id,
            &self.path,
            self.buffer,
            LspCapability::CodeAction,
            Freshen::Text(&text),
            Some(window.window_handle()),
            cx,
        );
        if docs.is_empty() {
            return not_available();
        }
        *self.actions_baseline.borrow_mut() = Some(LspStore::snapshot(self.host_id, cx));
        self.action_sources.lock().unwrap().clear();

        let multi = docs.len() > 1;
        // Fire all server requests concurrently before awaiting.
        let mut pending = Vec::with_capacity(docs.len());
        for doc in docs {
            let lsp_range = convert::offsets_to_lsp_range(&text, range.clone(), doc.encoding);
            let diagnostics = doc
                .diagnostics
                .iter()
                .filter(|d| {
                    d.range.start.line <= lsp_range.end.line
                        && d.range.end.line >= lsp_range.start.line
                })
                .cloned()
                .collect();
            let params = lsp_types::CodeActionParams {
                text_document: lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                range: lsp_range,
                context: lsp_types::CodeActionContext {
                    diagnostics,
                    only: None,
                    trigger_kind: Some(lsp_types::CodeActionTriggerKind::INVOKED),
                },
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };
            let req = doc
                .client
                .request::<lsp_types::request::CodeActionRequest>(params);
            pending.push((doc.server_id, doc.server_name, req));
        }

        let sources_out = std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
        let sources_bg = sources_out.clone();
        let collected = cx.background_spawn(async move {
            let mut merged = Vec::new();
            for (server_id, server_name, req) in pending {
                let items = match req.await {
                    Ok(Some(items)) => items,
                    Ok(None) => continue,
                    Err(e) => {
                        log::debug!("lsp {server_id}: codeAction: {e:#}");
                        continue;
                    }
                };
                for item in items {
                    let mut action = match item {
                        CodeActionOrCommand::CodeAction(a) => a,
                        CodeActionOrCommand::Command(command) => CodeAction {
                            title: command.title.clone(),
                            command: Some(command),
                            ..Default::default()
                        },
                    };
                    if action.disabled.is_some() {
                        continue;
                    }
                    let original_title = action.title.clone();
                    if multi && !action.title.contains(&server_name) {
                        action.title = format!("{} ({})", action.title, server_name);
                    }
                    sources_bg
                        .lock()
                        .unwrap()
                        .insert(action.title.clone(), (server_id.clone(), original_title));
                    merged.push(action);
                }
            }
            Ok(merged)
        });
        let shared = self.action_sources.clone();
        cx.spawn(async move |_| {
            let result = collected.await;
            if result.is_ok() {
                *shared.lock().unwrap() = std::mem::take(&mut *sources_out.lock().unwrap());
            }
            result
        })
    }

    fn perform_code_action(
        &self,
        _state: Entity<EditorState>,
        mut action: CodeAction,
        _push_to_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let origin = self
            .action_sources
            .lock()
            .unwrap()
            .get(&action.title)
            .cloned();
        let doc = if let Some((server_id, original_title)) = origin {
            action.title = original_title;
            LspStore::context_for_server(
                self.host_id,
                &self.path,
                self.buffer,
                &server_id,
                Freshen::Skip,
                Some(window.window_handle()),
                cx,
            )
        } else {
            self.context_for(LspCapability::CodeAction, Freshen::Skip, window, cx)
        };
        let Some(doc) = doc else {
            return Task::ready(Ok(()));
        };
        let resolvable = matches!(
            &doc.caps.code_action_provider,
            Some(lsp_types::CodeActionProviderCapability::Options(o))
                if o.resolve_provider == Some(true)
        );
        let baseline = self
            .actions_baseline
            .borrow_mut()
            .take()
            .unwrap_or_default();
        let client = doc.client.clone();
        let encoding = doc.encoding;
        let host = doc.host.clone();
        window.spawn(cx, async move |cx| {
            let action = if action.edit.is_none() && action.data.is_some() && resolvable {
                client
                    .request::<lsp_types::request::CodeActionResolveRequest>(action.clone())
                    .await
                    .unwrap_or(action)
            } else {
                action
            };
            if let Some(edit) = action.edit {
                let applied = cx.update(|_, cx| {
                    super::apply_workspace_edit(host, edit, encoding, Some(baseline), cx)
                })?;
                if !applied {
                    return Ok(());
                }
            }
            if let Some(command) = action.command {
                client
                    .request::<lsp_types::request::ExecuteCommand>(
                        lsp_types::ExecuteCommandParams {
                            command: command.command,
                            arguments: command.arguments.unwrap_or_default(),
                            work_done_progress_params: Default::default(),
                        },
                    )
                    .await?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{CompletionItem, Position, Range as LspRange, TextEdit};

    #[test]
    fn completion_matching_precedes_limit_and_uses_filter_text_and_server_order() {
        let text = Rope::from("let message = \"中文🎉\"; value.len");
        let mut items = (0..MAX_COMPLETIONS + 10)
            .map(|i| CompletionItem {
                label: format!("split_{i}"),
                sort_text: Some(format!("{i:04}")),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        items.extend([
            CompletionItem {
                label: "length_with_docs()".into(),
                filter_text: Some("len".into()),
                sort_text: Some("2".into()),
                ..Default::default()
            },
            CompletionItem {
                label: "len()".into(),
                filter_text: Some("len".into()),
                sort_text: Some("1".into()),
                ..Default::default()
            },
            CompletionItem {
                label: "len_but_server_says_not_to_match".into(),
                filter_text: Some("split_off".into()),
                ..Default::default()
            },
        ]);
        let items = matching_completions(items, &text, text.len(), Encoding::Utf16);
        assert_eq!(
            items
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>(),
            ["len()", "length_with_docs()"]
        );
    }

    #[test]
    fn completion_matching_uses_unicode_protocol_edit_range_without_converting_item() {
        let text = Rope::from("中🎉 receiver.长度");
        let range = LspRange::new(Position::new(0, 4), Position::new(0, 15));
        let item = CompletionItem {
            label: "Length".into(),
            filter_text: Some("receiver.长度".into()),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: "receiver.长度()".into(),
            })),
            ..Default::default()
        };
        let items = matching_completions(vec![item.clone()], &text, text.len(), Encoding::Utf16);
        assert_eq!(items, vec![item]);
        assert_eq!(
            completion_prefix_start(&text, text.len()),
            "中🎉 receiver.".len()
        );
        let converted = completion_to_editor(items[0].clone(), &text, Encoding::Utf16);
        let Some(CompletionTextEdit::Edit(edit)) = converted.text_edit else {
            panic!("expected primary edit");
        };
        assert_eq!(
            edit.range,
            LspRange::new(Position::new(0, 3), Position::new(0, 14))
        );
    }

    #[test]
    fn empty_completion_prefix_preserves_candidates_and_label_fallback_is_case_insensitive() {
        let items = vec![
            CompletionItem {
                label: "Length".into(),
                ..Default::default()
            },
            CompletionItem {
                label: "split_off".into(),
                ..Default::default()
            },
        ];
        let empty = Rope::from("中🎉 value.");
        assert_eq!(
            matching_completions(items.clone(), &empty, empty.len(), Encoding::Utf16).len(),
            2
        );
        let prefix = Rope::from("中🎉 value.le");
        let filtered = matching_completions(items, &prefix, prefix.len(), Encoding::Utf16);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "Length");
    }

    #[test]
    fn fuzzy_server_completions_survive_client_refinement() {
        let text = Rope::from("fb");
        let items = ["foo_bar", "FooBar"]
            .into_iter()
            .map(|label| CompletionItem {
                label: label.into(),
                filter_text: Some(label.into()),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range: LspRange::new(Position::new(0, 0), Position::new(0, 2)),
                    new_text: label.into(),
                })),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let matched = matching_completions(items.clone(), &text, text.len(), Encoding::Utf16);
        for item in items {
            assert!(matched.contains(&item));
        }
    }

    #[test]
    fn a_snippet_completion_arrives_as_plain_text_in_editor_columns() {
        let text = Rope::from("let 🎉 = fo\n");
        let item = CompletionItem {
            label: "foo".into(),
            insert_text_format: Some(InsertTextFormat::SNIPPET),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                // UTF-16: `let ` 4, emoji 2, ` = ` 3 → `fo` at 9..11.
                range: LspRange::new(Position::new(0, 9), Position::new(0, 11)),
                new_text: "foo(${1:x})$0".into(),
            })),
            ..Default::default()
        };
        let item = completion_to_editor(item, &text, Encoding::Utf16);
        let Some(CompletionTextEdit::Edit(edit)) = item.text_edit else {
            panic!("expected a plain edit");
        };
        assert_eq!(edit.new_text, "foo(x)");
        assert_eq!(
            edit.range,
            LspRange::new(Position::new(0, 8), Position::new(0, 10))
        );
        assert_eq!(item.insert_text_format, Some(InsertTextFormat::PLAIN_TEXT));
    }

    #[test]
    fn resolving_adds_imports_in_editor_columns_and_keeps_the_edit() {
        let text = Rope::from("use é;\nfoo\n");
        let item = CompletionItem {
            label: "foo".into(),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range: LspRange::new(Position::new(1, 0), Position::new(1, 3)),
                new_text: "foo".into(),
            })),
            ..Default::default()
        };
        let resolved = CompletionItem {
            label: "foo".into(),
            documentation: Some(lsp_types::Documentation::String("Does foo.".into())),
            // Echoed back as sent; must not be converted a second time.
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range: LspRange::new(Position::new(9, 9), Position::new(9, 9)),
                new_text: "wrong".into(),
            })),
            additional_text_edits: Some(vec![TextEdit {
                // After `use é;` — UTF-16 column 6 is char column 6 here.
                range: LspRange::new(Position::new(0, 6), Position::new(0, 6)),
                new_text: "\nuse bar::foo;".into(),
            }]),
            ..Default::default()
        };
        let merged = merge_resolved(item.clone(), resolved, &text, Encoding::Utf16);
        assert_eq!(merged.text_edit, item.text_edit);
        assert!(merged.documentation.is_some());
        assert_eq!(
            merged.additional_text_edits.unwrap()[0].new_text,
            "\nuse bar::foo;"
        );
        // Nothing to add: said so, so accepting does not ask again.
        let bare = merge_resolved(item.clone(), item, &text, Encoding::Utf16);
        assert_eq!(bare.additional_text_edits, Some(vec![]));
    }

    #[test]
    fn language_strings_in_a_hover_become_fenced_code() {
        let contents = lsp_types::HoverContents::Scalar(lsp_types::MarkedString::LanguageString(
            lsp_types::LanguageString {
                language: "rust".into(),
                value: "fn main()".into(),
            },
        ));
        let lsp_types::HoverContents::Scalar(lsp_types::MarkedString::String(s)) =
            fence_language_strings(contents)
        else {
            panic!("expected a markdown string");
        };
        assert_eq!(s, "```rust\nfn main()\n```");
        assert!(hover_is_empty(&lsp_types::HoverContents::Array(vec![])));
    }
}
