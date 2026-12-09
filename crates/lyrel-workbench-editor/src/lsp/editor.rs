//! Where the code editor meets the language servers: buffer synchronization,
//! LSP commands (go to definition, format, rename), and the clickable
//! status-bar LSP capsule with its server/workspace popover menu.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::EditorState;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, RopeExt as _, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, AnyElement, Context, Entity, WeakEntity, Window, div, px};
use lsp_types::Position;
use lyrel_foundation::core::lsp::LspActivationMode;
use lyrel_host::SharedHost;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};
use lyrel_ui_base::notification_history::NotificationWindowExt as _;

use super::convert::{self, Encoding};
use super::{Freshen, LspCapability, LspStatus, LspStore, ServerEntryState};
use crate::code_editor::{
    BarKind, BufferId, DocumentBufferGroup, EditorPanelEvent, EditorPanelState, LspFile,
};

const OPEN_LOCATION_READ_LIMIT: u64 = 16 * 1024 * 1024;

/// One buffer offered to the language servers (local or remote).
pub struct LspBuffer {
    pub id: BufferId,
    pub host: SharedHost,
    pub input: Entity<EditorState>,
    pub popups: Entity<super::popups::EditorPopups>,
    pub path: PathBuf,
    pub language: gpui_kit::SharedString,
    pub app: WeakEntity<EditorPanelState>,
}

impl EditorPanelState {
    fn lsp_enabled(cx: &gpui_kit::App) -> bool {
        cx.global::<lyrel_ui_base::config::Config>()
            .editor_lsp_enabled()
    }

    /// The set of open buffers changed — one opened, closed, or was saved
    /// under a new name. Servers start and documents open or close to match.
    pub fn lsp_sync_buffers(&self, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let buffers = if Self::lsp_enabled(cx) {
            self.lsp_files()
                .into_iter()
                .map(|f| LspBuffer {
                    id: f.id,
                    host: f.host,
                    input: f.input,
                    popups: f.popups,
                    path: f.path,
                    language: f.language,
                    app: app.clone(),
                })
                .collect()
        } else {
            Vec::new()
        };
        let app = cx.entity().downgrade();
        LspStore::register_window(
            cx.entity_id(),
            Rc::new(move |cx: &mut gpui_kit::App| {
                app.update(cx, |app, cx| app.lsp_sync_buffers(cx)).is_ok()
            }),
            cx,
        );
        LspStore::sync_window(cx.entity_id(), buffers, cx);
    }

    /// The window is closing: every document it owns is closed now, so an
    /// idle server can wind down instead of outliving the window (with a
    /// tray icon the app itself keeps running).
    pub fn lsp_window_closed(&self, cx: &mut Context<Self>) {
        LspStore::sync_window(cx.entity_id(), Vec::new(), cx);
    }

    /// A buffer's text changed.
    pub fn lsp_buffer_edited(&mut self, id: BufferId, cx: &mut Context<Self>) {
        let edits = self.buffers.take_pending_lsp_edits(id);
        if let Some(f) = self.lsp_file(id) {
            LspStore::edited_with_edits(f.id, f.host.id(), &f.path, edits, cx);
            self.lsp_signature_help_after_edit(&f, cx);
        }
    }

    /// A buffer was written to disk.
    pub fn lsp_buffer_saved(&self, id: BufferId, cx: &mut Context<Self>) {
        if let Some(f) = self.lsp_file(id) {
            LspStore::saved(f.id, f.host.id(), &f.path, cx);
        }
    }

    /// Toggles workspace-level LSP opt-in for the active code buffer's
    /// workspace (command palette / action equivalent of the status-bar
    /// capsule's Enable/Disable item).
    pub fn lsp_toggle_workspace(&mut self, code: &DocumentBufferGroup, cx: &mut Context<Self>) {
        let Some(f) = self.active_lsp_file(code) else {
            return;
        };
        let Some(snapshot) =
            LspStore::workspace_snapshot(f.host.id(), &f.path, f.language.as_ref(), cx)
        else {
            return;
        };
        if !snapshot.host_supported || snapshot.mode == LspActivationMode::Off {
            return;
        }
        LspStore::set_workspace_enabled(
            snapshot.host_id,
            &snapshot.host_key,
            &snapshot.workspace_root,
            !snapshot.active,
            cx,
        );
    }

    /// When a buffer's workspace is in `on_demand` mode and not yet active,
    /// opts the workspace in so explicit user LSP triggers (go to definition,
    /// format document, signature help) start the language server.
    pub(crate) fn lsp_opt_in_if_on_demand(&self, f: &LspFile, cx: &mut gpui_kit::App) {
        let Some(snapshot) =
            LspStore::workspace_snapshot(f.host.id(), &f.path, f.language.as_ref(), cx)
        else {
            return;
        };
        if snapshot.host_supported
            && snapshot.mode == LspActivationMode::OnDemand
            && !snapshot.active
        {
            LspStore::set_workspace_enabled(
                snapshot.host_id,
                &snapshot.host_key,
                &snapshot.workspace_root,
                true,
                cx,
            );
        }
    }

    /// The front file and its capable server context for `cap`.
    fn lsp_active_for(
        &self,
        code: &DocumentBufferGroup,
        cap: LspCapability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(LspFile, super::DocContext)> {
        let f = self.active_lsp_file(code)?;
        let text = f.input.read(cx).text().clone();
        let doc = LspStore::context_for_capability(
            f.host.id(),
            &f.path,
            f.id,
            cap,
            Freshen::Text(&text),
            Some(window.window_handle()),
            cx,
        )?;
        Some((f, doc))
    }

    /// The front file and its capable, ready (non-indexing) server context for
    /// `cap`. Returns `None` when LSP is off, unsupported, missing, starting,
    /// indexing (`!progress.is_empty()`), or lacks `cap`.
    pub(crate) fn lsp_ready_for(
        &self,
        code: &DocumentBufferGroup,
        cap: LspCapability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(LspFile, super::DocContext)> {
        let f = self.active_lsp_file(code)?;
        let text = f.input.read(cx).text().clone();
        let doc = LspStore::ready_context_for_capability(
            f.host.id(),
            &f.path,
            f.id,
            cap,
            Freshen::Text(&text),
            Some(window.window_handle()),
            cx,
        )?;
        Some((f, doc))
    }

    /// Resolve workspace search roots for Instant Navigation cross-file lookups.
    pub(crate) fn instant_nav_roots(
        &self,
        code: &DocumentBufferGroup,
        f: &LspFile,
        cx: &gpui_kit::App,
    ) -> Vec<PathBuf> {
        if !code.roots.is_empty() {
            return code.roots.clone();
        }
        if let Some(snap) =
            LspStore::workspace_snapshot(f.host.id(), &f.path, f.language.as_ref(), cx)
        {
            return vec![snap.workspace_root];
        }
        f.path
            .parent()
            .map(|p| vec![p.to_path_buf()])
            .unwrap_or_default()
    }

    /// Snapshot all open buffers on `host_id` for off-thread Instant Navigation.
    pub(crate) fn instant_nav_open_buffers(
        &self,
        host_id: lyrel_host::HostId,
        cx: &gpui_kit::App,
    ) -> Vec<crate::instant_nav::OpenBufferSnapshot> {
        self.lsp_files()
            .into_iter()
            .filter(|f| f.host.id() == host_id)
            .map(|f| crate::instant_nav::OpenBufferSnapshot {
                path: f.path,
                language: f.language.to_string(),
                text: f.input.read(cx).text().clone(),
            })
            .collect()
    }

    /// Hands a server's single answer to the shell: open `path` with the
    /// cursor on the 1-based `line`/`column`, through the same open-at-line
    /// path a `file.rs:12:5` link takes, so navigation history sees a
    /// definition jump like any other.
    pub fn open_location_at(
        &mut self,
        host: SharedHost,
        path: PathBuf,
        line: u32,
        column: u32,
        cx: &mut Context<Self>,
    ) {
        cx.emit(EditorPanelEvent::OpenLocationAt {
            host,
            path,
            line,
            column,
        });
    }

    /// Opens `path` with the cursor on a server's `position` — through the
    /// same open-at-line path a `file.rs:12:5` link takes. Reads unopened
    /// files strictly via `host.read_file` off the UI thread.
    pub fn lsp_open_location(
        &mut self,
        host: Option<SharedHost>,
        path: PathBuf,
        position: Position,
        encoding: Encoding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The open path counts columns in chars, from one.
        let open_buffer = self.lsp_files().into_iter().find(|f| {
            f.path == path.as_path() && host.as_ref().is_none_or(|h| f.host.id() == h.id())
        });
        if let Some(f) = open_buffer {
            let text = f.input.read(cx).text().clone();
            let character = convert::lsp_to_editor(&text, position, encoding).character;
            self.open_location_at(f.host, path, position.line + 1, character + 1, cx);
            return;
        }
        // Not open: the column is converted against the file on `host` off the UI thread.
        let read_host = host.unwrap_or_else(lyrel_host::local::new);
        let open_host = read_host.clone();
        let read_from = path.clone();
        let line = position.line as usize;
        cx.spawn_in(window, async move |editor, cx| {
            let character = cx
                .background_spawn(async move {
                    let bytes = read_host
                        .read_file(&read_from, OPEN_LOCATION_READ_LIMIT)
                        .ok()?;
                    let text = String::from_utf8(bytes).ok()?;
                    let line = text.lines().nth(line)?;
                    let byte = convert::byte_of_column(line, position.character, encoding);
                    Some(line[..byte].chars().count() as u32)
                })
                .await
                .unwrap_or(position.character);
            let _ = editor.update(cx, |editor, cx| {
                editor.open_location_at(open_host, path, position.line + 1, character + 1, cx);
            });
        })
        .detach();
    }

    /// F12: the definition of the symbol under the cursor.
    ///
    /// Routes to the attached LSP server when it is ready and not indexing,
    /// trusting its authoritative response (including empty results). Otherwise
    /// serves Instant Navigation immediately — while still triggering
    /// `lsp_opt_in_if_on_demand` in parallel for `OnDemand` workspaces.
    pub fn lsp_go_to_definition(
        &mut self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.active_lsp_file(code) else {
            return;
        };
        self.lsp_opt_in_if_on_demand(&f, cx);
        if let Some((f, doc)) = self.lsp_ready_for(code, LspCapability::Definition, window, cx) {
            self.lsp_run_location_request(
                f,
                doc,
                L10nKey::SearchHeadingDefinitions,
                "definition",
                super::providers::definition_request,
                window,
                cx,
            );
            return;
        }
        self.instant_go_to_definition(code, f, window, cx);
    }

    fn instant_go_to_definition(
        &mut self,
        code: &DocumentBufferGroup,
        f: LspFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = {
            let state = f.input.read(cx);
            (state.text().clone(), state.cursor())
        };
        let Some(symbol) = crate::instant_nav::symbol_at_cursor(&text, cursor, f.language.as_ref())
        else {
            return;
        };
        if crate::instant_nav::is_cursor_on_definition(&text, &symbol, f.language.as_ref()) {
            self.lsp_nav_task = None;
            self.instant_find_usages(code, f, window, cx);
            return;
        }
        let current = crate::instant_nav::OpenBufferSnapshot {
            path: f.path.clone(),
            language: f.language.to_string(),
            text,
        };
        let open_buffers = self.instant_nav_open_buffers(f.host.id(), cx);
        let roots = self.instant_nav_roots(code, &f, cx);
        let display_root = roots
            .first()
            .cloned()
            .or_else(|| f.path.parent().map(PathBuf::from))
            .unwrap_or_default();
        let host = f.host.clone();
        let open_host = host.clone();
        let limits = self.instant_nav_limits;

        self.lsp_nav_task = None;
        self.lsp_nav_task = Some(cx.spawn_in(window, async move |editor, cx| {
            let Some(result) = lyrel_ui_base::host_ops::off_thread(move || {
                crate::instant_nav::find_definitions(
                    &host,
                    &roots,
                    &current,
                    &open_buffers,
                    &symbol,
                    &limits,
                )
            })
            .await
            else {
                return;
            };
            let _ = editor.update(cx, |editor, cx| match result.locations.as_slice() {
                [] if !result.truncated => {}
                [one] if !result.truncated => {
                    editor.open_location_at(
                        open_host,
                        one.path.clone(),
                        one.line + 1,
                        one.column + 1,
                        cx,
                    );
                }
                many => {
                    let heading = if result.truncated {
                        L10nKey::SearchHeadingInstantDefinitionsTruncated
                    } else {
                        L10nKey::SearchHeadingInstantDefinitions
                    };
                    cx.emit(EditorPanelEvent::ShowLocations {
                        heading,
                        root: display_root,
                        locations: many.to_vec(),
                    });
                }
            });
        }));
    }

    /// Go to Type Definition (`textDocument/typeDefinition`) of the symbol under the cursor.
    pub fn lsp_go_to_type_definition(
        &mut self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lsp_go_to_locations(
            code,
            LspCapability::TypeDefinition,
            L10nKey::SearchHeadingTypeDefinitions,
            "typeDefinition",
            super::providers::type_definition_request,
            window,
            cx,
        );
    }

    /// Go to Implementation (`textDocument/implementation`) of the symbol under the cursor.
    pub fn lsp_go_to_implementation(
        &mut self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lsp_go_to_locations(
            code,
            LspCapability::Implementation,
            L10nKey::SearchHeadingImplementations,
            "implementation",
            super::providers::implementation_request,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn lsp_go_to_locations<F, Fut>(
        &mut self,
        code: &DocumentBufferGroup,
        cap: LspCapability,
        heading: L10nKey,
        label: &'static str,
        make_request: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(&super::DocContext, &gpui_kit::component::Rope, usize) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<Vec<lsp_types::LocationLink>>> + 'static,
    {
        if let Some(f) = self.active_lsp_file(code) {
            self.lsp_opt_in_if_on_demand(&f, cx);
        }
        let Some((f, doc)) = self.lsp_active_for(code, cap, window, cx) else {
            return;
        };
        self.lsp_run_location_request(f, doc, heading, label, make_request, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn lsp_run_location_request<F, Fut>(
        &mut self,
        f: LspFile,
        doc: super::DocContext,
        heading: L10nKey,
        label: &'static str,
        make_request: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(&super::DocContext, &gpui_kit::component::Rope, usize) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<Vec<lsp_types::LocationLink>>> + 'static,
    {
        self.lsp_nav_task = None;
        let state = f.input.read(cx);
        let request = make_request(&doc, state.text(), state.cursor());
        let (host, encoding, root) = (doc.host.clone(), doc.encoding, doc.root.clone());
        let sep = host.separator();
        self.lsp_nav_task = Some(cx.spawn_in(window, async move |editor, cx| {
            let links = match request.await {
                Ok(links) => links,
                Err(e) => {
                    log::debug!("lsp: {label}: {e:#}");
                    return;
                }
            };
            let places: Vec<_> = links
                .into_iter()
                .filter_map(|l| {
                    Some((
                        super::uri_to_path_for_host(&l.target_uri, sep)?,
                        l.target_selection_range.start,
                    ))
                })
                .collect();
            let _ = editor.update_in(cx, |editor, window, cx| match places.as_slice() {
                [] => {}
                [(path, position)] => editor.lsp_open_location(
                    Some(host),
                    path.clone(),
                    *position,
                    encoding,
                    window,
                    cx,
                ),
                _ => editor.lsp_show_places(host, heading, places, encoding, root, window, cx),
            });
        }));
    }

    /// ⇧⌥F: the configured formatter server's formatting of the whole file,
    /// applied as edits so it undoes like one.
    pub fn lsp_format_document(
        &mut self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(f) = self.active_lsp_file(code) {
            self.lsp_opt_in_if_on_demand(&f, cx);
        }
        let Some((f, doc)) = self.lsp_active_for(code, LspCapability::Formatting, window, cx)
        else {
            return;
        };
        self.lsp_format_task = None;
        let before = f.input.read(cx).text().clone();
        let request = doc.client.request::<lsp_types::request::Formatting>(
            lsp_types::DocumentFormattingParams {
                text_document: lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                options: lsp_types::FormattingOptions {
                    tab_size: f.indent.size as u32,
                    insert_spaces: !f.indent.hard_tabs,
                    trim_trailing_whitespace: Some(true),
                    insert_final_newline: Some(true),
                    ..Default::default()
                },
                work_done_progress_params: Default::default(),
            },
        );
        let input = f.input.clone();
        let encoding = doc.encoding;
        self.lsp_format_task = Some(cx.spawn_in(window, async move |_, cx| {
            let edits = match request.await {
                Ok(Some(edits)) if !edits.is_empty() => edits,
                Ok(_) => return,
                Err(e) => {
                    log::info!("lsp: formatting: {e:#}");
                    return;
                }
            };
            let _ = cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    if *state.text() != before {
                        return;
                    }
                    let edits = convert::edits_to_editor(&before, &edits, encoding);
                    state.apply_lsp_edits(&edits, window, cx);
                });
            });
        }));
    }

    /// F2: asks for a new name for the symbol under the cursor.
    ///
    /// When the server advertises `renameProvider.prepareProvider = true`,
    /// validates the symbol via `textDocument/prepareRename` first, rejecting
    /// with a notice if the server returns `null` or an error, or prefilling
    /// the returned placeholder / range text.
    pub fn lsp_rename_start(
        &mut self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((f, doc)) = self.lsp_active_for(code, LspCapability::Rename, window, cx) else {
            return;
        };
        let (text, offset) = {
            let state = f.input.read(cx);
            (state.text().clone(), state.cursor())
        };
        let fallback_word = text
            .word_range(offset)
            .map(|r| text.slice(r).to_string())
            .filter(|w| !w.trim().is_empty());
        let id = f.id;
        let has_prepare = matches!(
            &doc.caps.rename_provider,
            Some(lsp_types::OneOf::Right(opts)) if opts.prepare_provider == Some(true)
        );
        self.lsp_rename_task = None;
        if !has_prepare {
            let Some(word) = fallback_word else {
                return;
            };
            self.open_bar(BarKind::Rename { id, offset }, word, window, cx);
            return;
        }
        let params = lsp_types::TextDocumentPositionParams::new(
            lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
            convert::offset_to_lsp(&text, offset, doc.encoding),
        );
        let request = doc
            .client
            .request::<lsp_types::request::PrepareRenameRequest>(params);
        let encoding = doc.encoding;
        let input = f.input.clone();
        self.lsp_rename_task = Some(cx.spawn_in(window, async move |editor, cx| {
            let result = request.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                // Ignore stale prepareRename if the buffer changed while waiting.
                if *input.read(cx).text() != text {
                    return;
                }
                match result {
                    Ok(Some(response)) => {
                        let initial = match response {
                            lsp_types::PrepareRenameResponse::Range(range) => {
                                let start = convert::lsp_to_offset(&text, range.start, encoding);
                                let end = convert::lsp_to_offset(&text, range.end, encoding);
                                if start < end {
                                    Some(text.slice(start..end).to_string())
                                } else {
                                    fallback_word
                                }
                            }
                            lsp_types::PrepareRenameResponse::RangeWithPlaceholder {
                                placeholder,
                                ..
                            } => Some(placeholder),
                            lsp_types::PrepareRenameResponse::DefaultBehavior {
                                default_behavior: true,
                            } => fallback_word,
                            lsp_types::PrepareRenameResponse::DefaultBehavior {
                                default_behavior: false,
                            } => None,
                        };
                        if let Some(initial) = initial.filter(|s| !s.trim().is_empty()) {
                            editor.open_bar(BarKind::Rename { id, offset }, initial, window, cx);
                        } else {
                            window.notify_app(t(L10nKey::LspRenameNotAllowed).to_owned(), cx);
                        }
                    }
                    Ok(None) => {
                        window.notify_app(t(L10nKey::LspRenameNotAllowed).to_owned(), cx);
                    }
                    Err(e) => {
                        window.notify_app(
                            lyrel_ui_base::host_ops::failure(
                                t(L10nKey::LspRenameNotAllowed).to_owned(),
                                &format!("{e:#}"),
                            ),
                            cx,
                        );
                    }
                }
            });
        }));
    }

    /// The rename prompt was answered.
    pub fn lsp_rename(
        &mut self,
        id: BufferId,
        offset: usize,
        new_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.lsp_file(id) else {
            return;
        };
        let text = f.input.read(cx).text().clone();
        let Some(doc) = LspStore::context_for_capability(
            f.host.id(),
            &f.path,
            f.id,
            LspCapability::Rename,
            Freshen::Text(&text),
            Some(window.window_handle()),
            cx,
        ) else {
            return;
        };
        let baseline = LspStore::snapshot(f.host.id(), cx);
        let old_name = text
            .word_range(offset)
            .map(|r| text.slice(r).to_string())
            .unwrap_or_default();
        let request = doc
            .client
            .request::<lsp_types::request::Rename>(lsp_types::RenameParams {
                text_document_position: lsp_types::TextDocumentPositionParams::new(
                    lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                    convert::offset_to_lsp(&text, offset, doc.encoding),
                ),
                new_name,
                work_done_progress_params: Default::default(),
            });
        let encoding = doc.encoding;
        let host = doc.host.clone();
        cx.spawn_in(window, async move |_, cx| {
            let result = request.await;
            let _ = cx.update(|window, cx| match result {
                Ok(Some(edit)) => {
                    super::apply_workspace_edit(host, edit, encoding, Some(baseline), cx);
                }
                Ok(None) => {}
                Err(e) => {
                    let context = t_fmt(L10nKey::LspRenameFailed, &[("name", &old_name)]);
                    window.notify_app(
                        lyrel_ui_base::host_ops::failure(context, &format!("{e:#}")),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// ⌘.: the server's fixes and refactors at the cursor, in the editor's
    /// own code-action menu.
    pub fn lsp_code_actions(
        &mut self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_lsp_file(code).is_none() {
            return;
        }
        window.dispatch_action(Box::new(gpui_kit::component::input::ToggleCodeActions), cx);
    }

    /// The language-server commands for the editor's right-click menu, once
    /// the buffer has at least one running server.
    pub fn lsp_menu_items(&self, menu: PopupMenu, id: BufferId, cx: &gpui_kit::App) -> PopupMenu {
        use lyrel_ui_base::actions::{
            EditorFindReferences, EditorFormatDocument, EditorGoToDefinition,
            EditorGoToImplementation, EditorGoToTypeDefinition, EditorQuickFix, EditorRenameSymbol,
        };
        let Some(f) = self.lsp_file(id) else {
            return menu;
        };
        if !matches!(
            LspStore::status(f.host.id(), &f.path, f.language.as_ref(), cx),
            Some(LspStatus::Running { .. })
        ) {
            return menu;
        }
        menu.separator()
            .menu(
                t(L10nKey::LspGoToDefinition),
                Box::new(EditorGoToDefinition),
            )
            .menu(
                t(L10nKey::LspGoToTypeDefinition),
                Box::new(EditorGoToTypeDefinition),
            )
            .menu(
                t(L10nKey::LspGoToImplementation),
                Box::new(EditorGoToImplementation),
            )
            .menu(
                t(L10nKey::LspFindReferences),
                Box::new(EditorFindReferences),
            )
            .menu(t(L10nKey::LspQuickFix), Box::new(EditorQuickFix))
            .menu(
                t(L10nKey::LspRenameSymbolAction),
                Box::new(EditorRenameSymbol),
            )
            .menu(
                t(L10nKey::LspFormatDocument),
                Box::new(EditorFormatDocument),
            )
    }

    /// Clickable status-bar LSP capsule showing aggregate state (off, indexing
    /// progress, running servers + problem counts, down, missing, or
    /// unsupported) and opening a lightweight popover menu with workspace
    /// enable/disable, per-server restart, and navigation to Editor Settings.
    pub fn render_lsp_status(
        &self,
        code: &DocumentBufferGroup,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, bool)> {
        let f = self.active_lsp_file(code)?;
        let snapshot = LspStore::workspace_snapshot(f.host.id(), &f.path, f.language.as_ref(), cx)?;

        let label = snapshot.capsule_label();
        let dot_color = if !snapshot.host_supported {
            cx.theme().warning
        } else if !snapshot.active {
            cx.theme().muted_foreground
        } else if snapshot.multi_window_conflict {
            cx.theme().warning
        } else if snapshot
            .servers
            .iter()
            .any(|s| s.state == ServerEntryState::Down)
            && !snapshot
                .servers
                .iter()
                .any(|s| s.state == ServerEntryState::Running)
        {
            cx.theme().danger
        } else if snapshot
            .servers
            .iter()
            .any(|s| s.progress.is_some() || s.state == ServerEntryState::Starting)
        {
            cx.theme().accent
        } else if snapshot
            .servers
            .iter()
            .any(|s| s.state == ServerEntryState::Running)
        {
            if snapshot.errors > 0 {
                cx.theme().danger
            } else if snapshot.warnings > 0 {
                cx.theme().warning
            } else {
                cx.theme().success
            }
        } else {
            cx.theme().warning
        };

        let editor_entity = cx.entity().downgrade();
        let menu_snapshot = snapshot.clone();
        let capsule = Button::new("lsp-status-capsule")
            .ghost()
            .xsmall()
            .child(
                h_flex()
                    .gap(px(5.))
                    .items_center()
                    .font_features(lyrel_ui_base::display::tabular_figures())
                    .child(div().flex_none().size(px(6.)).rounded_full().bg(dot_color))
                    .child(div().whitespace_nowrap().child(label)),
            )
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _window, _cx| {
                if !menu_snapshot.host_supported {
                    if let Some(hint) = menu_snapshot.unsupported_hint_key() {
                        menu = menu.item(PopupMenuItem::new(t(hint)).disabled(true));
                    }
                    if menu_snapshot.can_update_remote_server() {
                        let editor = editor_entity.clone();
                        let host_id = menu_snapshot.host_id;
                        menu = menu.item(
                            PopupMenuItem::new(t(L10nKey::LspCapsuleUpdateRemoteServer)).on_click(
                                move |_, _window, cx| {
                                    let _ = editor.update(cx, |_, cx| {
                                        cx.emit(EditorPanelEvent::UpdateRemoteServer(host_id));
                                    });
                                },
                            ),
                        );
                    }
                } else if menu_snapshot.mode == LspActivationMode::Off {
                    menu = menu
                        .item(PopupMenuItem::new(t(L10nKey::LspCapsuleGlobalOff)).disabled(true));
                } else {
                    if menu_snapshot.multi_window_conflict {
                        menu = menu
                            .item(
                                PopupMenuItem::new(t(L10nKey::LspCapsuleMultiWindowConflictHint))
                                    .disabled(true),
                            )
                            .separator();
                    }
                    for srv in &menu_snapshot.servers {
                        let status_text = if let Some(prog) = &srv.progress {
                            match prog.percentage {
                                Some(pct) => format!("{} ({pct}%)", prog.title),
                                None => format!("{}…", prog.title),
                            }
                        } else {
                            match srv.state {
                                ServerEntryState::Running => {
                                    t(L10nKey::LspCapsuleStateRunning).to_owned()
                                }
                                ServerEntryState::Starting => {
                                    t(L10nKey::LspCapsuleStateStarting).to_owned()
                                }
                                ServerEntryState::Missing => {
                                    t(L10nKey::LspCapsuleStateMissing).to_owned()
                                }
                                ServerEntryState::Down => {
                                    t(L10nKey::LspCapsuleStateDown).to_owned()
                                }
                                ServerEntryState::Off => t(L10nKey::LspCapsuleStateOff).to_owned(),
                                ServerEntryState::Unsupported => {
                                    t(L10nKey::LspCapsuleUnsupported).to_owned()
                                }
                            }
                        };
                        let row_label = format!("{} — {status_text}", srv.display_name);
                        menu = menu.item(PopupMenuItem::new(row_label).disabled(true));
                        if matches!(
                            srv.state,
                            ServerEntryState::Running | ServerEntryState::Down
                        ) {
                            let key = srv.key.clone();
                            let restart_label = t_fmt(
                                L10nKey::LspCapsuleRestartServer,
                                &[("name", &srv.display_name)],
                            );
                            menu = menu.item(PopupMenuItem::new(restart_label).on_click(
                                move |_, _window, cx| {
                                    LspStore::restart_server(&key, cx);
                                },
                            ));
                        }
                    }

                    menu = menu.separator();
                    let host_id = menu_snapshot.host_id;
                    let host_key = menu_snapshot.host_key.clone();
                    let workspace_root = menu_snapshot.workspace_root.clone();
                    let next_enabled = !menu_snapshot.active;
                    let toggle_label = if next_enabled {
                        t(L10nKey::LspCapsuleEnableWorkspace)
                    } else {
                        t(L10nKey::LspCapsuleDisableWorkspace)
                    };
                    menu = menu.item(PopupMenuItem::new(toggle_label).on_click(
                        move |_, _window, cx| {
                            LspStore::set_workspace_enabled(
                                host_id,
                                &host_key,
                                &workspace_root,
                                next_enabled,
                                cx,
                            );
                        },
                    ));
                }

                let editor = editor_entity.clone();
                menu.separator().item(
                    PopupMenuItem::new(t(L10nKey::LspCapsuleOpenSettings)).on_click(
                        move |_, _window, cx| {
                            let _ = editor.update(cx, |_, cx| {
                                cx.emit(EditorPanelEvent::OpenEditorSettings);
                            });
                        },
                    ),
                )
            })
            .into_any_element();

        Some((capsule, false))
    }
}
