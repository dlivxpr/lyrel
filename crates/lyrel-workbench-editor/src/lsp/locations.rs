//! Places a language server points at — every reference to a symbol, or a
//! definition with more than one answer — handed to the shell as typed
//! events it lists in the search's Locations tab: arrowing through it
//! previews a place in the file in front, Return goes there.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{App, AppContext as _, Context, Window};
use lsp_types::Position;
use lyrel_host::{HostId, SharedHost};

use super::convert::{self, Encoding};
use super::{Freshen, LspCapability, LspStore};
use crate::code_editor::{BufferId, DocumentBufferGroup, EditorPanelEvent, EditorPanelState};
use lyrel_ui_base::i18n::L10nKey;

/// One place, in the editor's terms: 0-based, the column counted in chars,
/// with the line it is on for the row to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub line: u32,
    pub column: u32,
    pub text: String,
}

/// The longest line text a row shows.
const LINE_PREVIEW: usize = 160;
const LOCATION_READ_LIMIT: u64 = 16 * 1024 * 1024;

/// Converts server positions to [`Found`]s on `host`. Files open in the editor
/// are measured against their buffer (`open`), the rest via `host.read_file` —
/// must run off the main thread. Sorted by file, then position, duplicates
/// dropped.
pub fn resolve_on_host(
    host: &SharedHost,
    places: Vec<(PathBuf, Position)>,
    open: HashMap<PathBuf, Rope>,
    enc: Encoding,
) -> Vec<Found> {
    let mut found: Vec<Found> = measure_on_host(host, places, &open, enc)
        .into_iter()
        .flatten()
        .collect();
    found.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
    found.dedup();
    found
}

/// [`resolve_on_host`] without the sorting: one answer per place, in order,
/// `None` for a place past the end of its file.
pub fn measure_on_host(
    host: &SharedHost,
    places: Vec<(PathBuf, Position)>,
    open: &HashMap<PathBuf, Rope>,
    enc: Encoding,
) -> Vec<Option<Found>> {
    let mut read: HashMap<PathBuf, Option<Vec<String>>> = HashMap::new();
    places
        .into_iter()
        .map(|(path, pos)| {
            let line = match open.get(&path) {
                Some(rope) if (pos.line as usize) < rope.lines_len() => {
                    rope.slice_line(pos.line as usize).to_string()
                }
                Some(_) => return None,
                None => read
                    .entry(path.clone())
                    .or_insert_with(|| {
                        host.read_file(&path, LOCATION_READ_LIMIT)
                            .ok()
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                            .map(|t| t.lines().map(str::to_owned).collect())
                    })
                    .as_ref()
                    .and_then(|lines| lines.get(pos.line as usize).cloned())
                    .unwrap_or_default(),
            };
            let byte = convert::byte_of_column(&line, pos.character, enc);
            let column = line[..byte].chars().count() as u32;
            let text: String = line.trim().chars().take(LINE_PREVIEW).collect();
            Some(Found {
                path,
                line: pos.line,
                column,
                text,
            })
        })
        .collect()
}

/// Convenience wrapper for local-host callers and tests.
pub fn resolve(
    places: Vec<(PathBuf, Position)>,
    open: HashMap<PathBuf, Rope>,
    enc: Encoding,
) -> Vec<Found> {
    let host = lyrel_host::local::new();
    resolve_on_host(&host, places, open, enc)
}

impl EditorPanelState {
    /// The open buffers' texts on `host_id`, for measuring places in them.
    fn lsp_open_texts(&self, host_id: HostId, cx: &App) -> HashMap<PathBuf, Rope> {
        self.lsp_files()
            .into_iter()
            .filter(|f| f.host.id() == host_id)
            .map(|f| (f.path, f.input.read(cx).text().clone()))
            .collect()
    }

    /// Whether any attached server for the front file answers project-wide
    /// symbol queries — what the shell's Symbols tab asks before offering the
    /// query box.
    pub fn lsp_project_symbols_available(&self, code: &DocumentBufferGroup, cx: &mut App) -> bool {
        let Some(f) = self.active_lsp_file(code) else {
            return false;
        };
        !LspStore::contexts_for_capability(
            f.host.id(),
            &f.path,
            f.id,
            LspCapability::WorkspaceSymbol,
            Freshen::Skip,
            None,
            cx,
        )
        .is_empty()
    }

    /// Shows what a server found: one place is gone to at once, several
    /// are listed for the shell to pick from.
    #[allow(clippy::too_many_arguments)]
    pub fn lsp_show_places(
        &mut self,
        host: SharedHost,
        heading: L10nKey,
        places: Vec<(PathBuf, Position)>,
        encoding: Encoding,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if places.is_empty() {
            return;
        }
        let open = self.lsp_open_texts(host.id(), cx);
        let open_host = host.clone();
        cx.spawn_in(window, async move |editor, cx| {
            let found = cx
                .background_spawn(async move { resolve_on_host(&host, places, open, encoding) })
                .await;
            let _ = editor.update(cx, |editor, cx| match found.as_slice() {
                [] => {}
                [one] => editor.open_location_at(
                    open_host,
                    one.path.clone(),
                    one.line + 1,
                    one.column + 1,
                    cx,
                ),
                many => cx.emit(EditorPanelEvent::ShowLocations {
                    heading,
                    root,
                    locations: many.to_vec(),
                }),
            });
        })
        .detach();
    }

    /// ⇧F12: every reference to the symbol under the cursor.
    ///
    /// Routes to the attached LSP server when it is ready and not indexing,
    /// trusting its authoritative response (including empty results). Otherwise
    /// serves Instant Navigation Find Usages immediately — while still
    /// triggering `lsp_opt_in_if_on_demand` in parallel for `OnDemand`
    /// workspaces.
    pub fn lsp_find_references(
        &mut self,
        code: &DocumentBufferGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.active_lsp_file(code) else {
            return;
        };
        self.lsp_opt_in_if_on_demand(&f, cx);
        if let Some((f, doc)) = self.lsp_ready_for(code, LspCapability::References, window, cx) {
            let (text, offset) = {
                let state = f.input.read(cx);
                (state.text().clone(), state.cursor())
            };
            self.lsp_references_task = None;
            let request =
                doc.client
                    .request::<lsp_types::request::References>(lsp_types::ReferenceParams {
                        text_document_position: lsp_types::TextDocumentPositionParams::new(
                            lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                            convert::offset_to_lsp(&text, offset, doc.encoding),
                        ),
                        work_done_progress_params: Default::default(),
                        partial_result_params: Default::default(),
                        context: lsp_types::ReferenceContext {
                            include_declaration: true,
                        },
                    });
            let (host, encoding, root) = (doc.host.clone(), doc.encoding, doc.root.clone());
            let sep = host.separator();
            self.lsp_references_task = Some(cx.spawn_in(window, async move |editor, cx| {
                let locations = match request.await {
                    Ok(locations) => locations.unwrap_or_default(),
                    Err(e) => {
                        log::debug!("lsp: references: {e:#}");
                        return;
                    }
                };
                let places = locations
                    .into_iter()
                    .filter_map(|l| {
                        Some((super::uri_to_path_for_host(&l.uri, sep)?, l.range.start))
                    })
                    .collect();
                let _ = editor.update_in(cx, |editor, window, cx| {
                    editor.lsp_show_places(
                        host,
                        L10nKey::SearchHeadingReferences,
                        places,
                        encoding,
                        root,
                        window,
                        cx,
                    )
                });
            }));
            return;
        }
        self.instant_find_usages(code, f, window, cx);
    }

    pub(crate) fn instant_find_usages(
        &mut self,
        code: &DocumentBufferGroup,
        f: crate::code_editor::LspFile,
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
        let limits = self.instant_nav_limits;

        self.lsp_references_task = None;
        self.lsp_references_task = Some(cx.spawn_in(window, async move |editor, cx| {
            let Some(result) = lyrel_ui_base::host_ops::off_thread(move || {
                crate::instant_nav::find_usages(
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
            if result.locations.is_empty() && !result.truncated {
                return;
            }
            let heading = if result.truncated {
                L10nKey::SearchHeadingInstantUsagesTruncated
            } else {
                L10nKey::SearchHeadingInstantUsages
            };
            let _ = editor.update(cx, |_, cx| {
                cx.emit(EditorPanelEvent::ShowLocations {
                    heading,
                    root: display_root,
                    locations: result.locations,
                });
            });
        }));
    }

    /// Aggregates `workspace/symbol` across all capable active servers for the
    /// front file's workspace.
    pub fn lsp_workspace_query(
        &mut self,
        path: &Path,
        requester: BufferId,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lsp_workspace_symbol_seq = self.lsp_workspace_symbol_seq.wrapping_add(1);
        let seq = self.lsp_workspace_symbol_seq;
        // Drop any previous in-flight workspace-symbol request in this window
        // so its `CancelOnDrop` immediately sends `$/cancelRequest`.
        self.lsp_workspace_symbol_task = None;
        if query.trim().is_empty() {
            cx.emit(EditorPanelEvent::ShowWorkspaceSymbols {
                root: PathBuf::new(),
                hits: Vec::new(),
            });
            return;
        }
        let Some(f) = self.lsp_file(requester) else {
            return;
        };
        let docs = LspStore::contexts_for_capability(
            f.host.id(),
            path,
            requester,
            LspCapability::WorkspaceSymbol,
            Freshen::Skip,
            None,
            cx,
        );
        if docs.is_empty() {
            return;
        }
        let host = docs[0].host.clone();
        let root = docs[0].root.clone();
        let open = self.lsp_open_texts(host.id(), cx);
        let front = path.to_path_buf();
        let sep = host.separator();
        self.lsp_workspace_symbol_task = Some(cx.spawn_in(window, async move |editor, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let still_current = editor
                .read_with(cx, |e, _| e.lsp_workspace_symbol_seq == seq)
                .unwrap_or(false);
            if !still_current {
                return;
            }
            // Dispatch `workspace/symbol` to every capable active server concurrently.
            let pending: Vec<_> = docs
                .into_iter()
                .map(|doc| {
                    let req = doc
                        .client
                        .request::<lsp_types::request::WorkspaceSymbolRequest>(
                            lsp_types::WorkspaceSymbolParams {
                                query: query.clone(),
                                work_done_progress_params: Default::default(),
                                partial_result_params: Default::default(),
                            },
                        );
                    (doc.server_id, doc.encoding, req)
                })
                .collect();

            let mut per_server_symbols: Vec<(Encoding, Vec<WorkspaceHit>)> = Vec::new();
            for (server_id, encoding, req) in pending {
                match req.await {
                    Ok(Some(symbols)) => {
                        let filtered: Vec<WorkspaceHit> = workspace_symbols_for_host(symbols, sep)
                            .into_iter()
                            .filter(|s| s.path != front)
                            .collect();
                        if !filtered.is_empty() {
                            per_server_symbols.push((encoding, filtered));
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log::debug!("lsp {server_id}: workspace/symbol: {e:#}");
                    }
                }
            }
            let hits = cx
                .background_spawn(async move {
                    let mut merged: Vec<(Found, WorkspaceHit)> = Vec::new();
                    for (encoding, symbols) in per_server_symbols {
                        let places = symbols
                            .iter()
                            .map(|s| (s.path.clone(), s.position))
                            .collect();
                        for (found, symbol) in measure_on_host(&host, places, &open, encoding)
                            .into_iter()
                            .zip(symbols)
                        {
                            if let Some(found) = found {
                                let dup = merged.iter().any(|(f, s)| {
                                    f.path == found.path
                                        && f.line == found.line
                                        && f.column == found.column
                                        && s.name == symbol.name
                                });
                                if !dup {
                                    merged.push((found, symbol));
                                }
                            }
                        }
                    }
                    merged.truncate(MAX_WORKSPACE_SYMBOLS);
                    merged
                })
                .await;
            let still_current = editor
                .read_with(cx, |e, _| e.lsp_workspace_symbol_seq == seq)
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let _ = editor.update(cx, |_, cx| {
                cx.emit(EditorPanelEvent::ShowWorkspaceSymbols { root, hits });
            });
        }));
    }
}

/// The most project symbols (LSP `workspace/symbol`) listed for one query.
const MAX_WORKSPACE_SYMBOLS: usize = 200;

/// One project symbol, before its column is measured. "Workspace" is the
/// protocol's word for the server's project root — not a lyrel workspace.
pub struct WorkspaceHit {
    pub name: String,
    pub kind: lsp_types::SymbolKind,
    pub container: Option<String>,
    pub path: PathBuf,
    pub position: Position,
}

/// A `workspace/symbol` answer in either of its shapes, decoded for `separator`.
#[allow(deprecated)]
pub fn workspace_symbols_for_host(
    answer: lsp_types::WorkspaceSymbolResponse,
    separator: char,
) -> Vec<WorkspaceHit> {
    use lsp_types::{OneOf, WorkspaceSymbolResponse};
    let hits: Vec<WorkspaceHit> = match answer {
        WorkspaceSymbolResponse::Flat(symbols) => symbols
            .into_iter()
            .filter_map(|s| {
                Some(WorkspaceHit {
                    path: super::uri_to_path_for_host(&s.location.uri, separator)?,
                    position: s.location.range.start,
                    name: s.name,
                    kind: s.kind,
                    container: s.container_name,
                })
            })
            .collect(),
        WorkspaceSymbolResponse::Nested(symbols) => symbols
            .into_iter()
            .filter_map(|s| {
                let (uri, position) = match s.location {
                    OneOf::Left(l) => (l.uri, l.range.start),
                    OneOf::Right(l) => (l.uri, Position::default()),
                };
                Some(WorkspaceHit {
                    path: super::uri_to_path_for_host(&uri, separator)?,
                    position,
                    name: s.name,
                    kind: s.kind,
                    container: s.container_name,
                })
            })
            .collect(),
    };
    hits.into_iter().take(MAX_WORKSPACE_SYMBOLS).collect()
}

pub fn workspace_symbols(answer: lsp_types::WorkspaceSymbolResponse) -> Vec<WorkspaceHit> {
    workspace_symbols_for_host(answer, std::path::MAIN_SEPARATOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_measured_against_open_buffers_and_the_disk() {
        let dir = tempfile::TempDir::new().unwrap();
        let on_disk = dir.path().join("b.rs");
        std::fs::write(&on_disk, "fn b() {\n    let 🎉 = a();\n}\n").unwrap();
        let open_path = dir.path().join("a.rs");
        let open = HashMap::from([(open_path.clone(), Rope::from("pub fn é_a() {}\n"))]);
        let found = resolve(
            vec![
                // `a` after the emoji: UTF-16 column 13, char column 12.
                (on_disk.clone(), Position::new(1, 13)),
                (open_path.clone(), Position::new(0, 7)),
                (open_path.clone(), Position::new(0, 7)),
                (open_path.clone(), Position::new(9, 0)),
            ],
            open,
            Encoding::Utf16,
        );
        assert_eq!(
            found,
            [
                Found {
                    path: open_path,
                    line: 0,
                    column: 7,
                    text: "pub fn é_a() {}".into(),
                },
                Found {
                    path: on_disk,
                    line: 1,
                    column: 12,
                    text: "let 🎉 = a();".into(),
                },
            ]
        );
    }
}
