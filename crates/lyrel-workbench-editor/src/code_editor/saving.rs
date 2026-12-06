use super::*;

mod fidelity;

/// Idle delay after an edit before Auto save writes a dirty persisted buffer.
pub const AUTO_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(1000);

/// Maximum time explicit Format on save waits for `textDocument/formatting`
/// before falling back to writing the unformatted buffer.
pub const FORMAT_ON_SAVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// A captured workbench intent. The editor never resolves it from current focus.
#[derive(Clone, Debug)]
pub enum AfterUnsaved {
    CloseTab(TabId),
    CloseFiles {
        tab: TabId,
        ids: Vec<BufferId>,
        group: split::GroupId,
    },
    ClosePane(gpui_kit::EntityId),
    CloseWindow,
    Quit,
}

pub struct SaveWaiter {
    ids: Vec<BufferId>,
    then: AfterUnsaved,
}

#[derive(Clone, Copy)]
pub enum BarKind {
    GoToLine { id: BufferId },
    SaveAs { id: BufferId },
    Rename { id: BufferId, offset: usize },
}

pub struct EditorBar {
    kind: BarKind,
    identity: SaveIdentity,
    input: Entity<InputState>,
    error: Option<SharedString>,
    _sub: Subscription,
}

impl EditorBar {
    /// The bar's current input text, for tests asserting what was typed or
    /// prefilled (for example a Save As target's extension).
    #[cfg(any(test, feature = "test-support"))]
    pub fn input_value(&self, cx: &gpui_kit::App) -> String {
        self.input.read(cx).value().to_string()
    }
}

#[derive(Clone)]
struct SaveIdentity {
    id: BufferId,
    host: HostId,
    path: PathBuf,
    untitled: Option<u32>,
    epoch: u64,
    document: gpui_kit::EntityId,
}

struct SaveOptions {
    force: bool,
    save_as: Option<PathBuf>,
    explicit: bool,
}

fn document_identity(file: &OpenFile, cx: &gpui_kit::App) -> gpui_kit::EntityId {
    match &file.input {
        EditorInput::Code(input) => input.entity_id(),
        EditorInput::Markdown(view) => view.read(cx).document().entity_id(),
        // SVG's identity is the shared code EditorState.
        EditorInput::Svg(view) => view.read(cx).source().entity_id(),
        // JSON's identity is the shared code EditorState.
        EditorInput::Json(view) => view.read(cx).source().entity_id(),
        // YAML's identity is the shared code EditorState.
        EditorInput::Yaml(view) => view.read(cx).source().entity_id(),
        // TOML's identity is the shared code EditorState.
        EditorInput::Toml(view) => view.read(cx).source().entity_id(),
        // CSV/TSV's identity is the shared code EditorState.
        EditorInput::Csv(view) => view.read(cx).source().entity_id(),
        // XML's identity is the shared code EditorState.
        EditorInput::Xml(view) => view.read(cx).source().entity_id(),
        // Read-only content still has a stable identity for save-side prompts.
        EditorInput::Image(view) => view.entity_id(),
        EditorInput::Sqlite(view) => view.entity_id(),
        EditorInput::Book(view) => view.read(cx).document().entity_id(),
        EditorInput::Pdf(view) => view.read(cx).document().entity_id(),
        // A draw.io preview also never saves in this ticket; the document is
        // the stable identity a prompt would name.
        EditorInput::Drawio(view) => view.read(cx).document().entity_id(),
    }
}

impl OpenFile {
    /// An in-flight write can still change the saved baseline after an Undo
    /// has made the buffer look clean. Closing then needs an unsaved decision.
    pub fn has_unsaved_changes(&self) -> bool {
        self.dirty || self.saving_changes
    }
}

impl EditorPanelState {
    fn save_identity(&self, id: BufferId, cx: &gpui_kit::App) -> Option<SaveIdentity> {
        let file = self.buffers.get(id)?;
        Some(SaveIdentity {
            id,
            host: file.host.id(),
            path: file.path.clone(),
            untitled: file.untitled,
            epoch: self.prompt_epoch,
            document: document_identity(file, cx),
        })
    }

    fn accepts_prompt(&mut self, identity: &SaveIdentity, cx: &gpui_kit::App) -> bool {
        if self.prompt_epoch != identity.epoch {
            return false;
        }
        let valid = self.buffers.get(identity.id).is_some_and(|file| {
            file.host.id() == identity.host
                && file.path == identity.path
                && file.untitled == identity.untitled
                && document_identity(file, cx) == identity.document
        });
        if !valid {
            self.saves_failed(identity.id);
        }
        valid
    }

    pub fn retire_prompts(&mut self) {
        self.prompt_epoch = self.prompt_epoch.wrapping_add(1);
        self.unsaved_prompt_open = false;
        self.waiters.clear();
        self.save_as_prompts.clear();
        self.bar = None;
    }

    fn auto_save_eligible(file: &OpenFile, cx: &gpui_kit::App) -> bool {
        cx.try_global::<lyrel_ui_base::config::Config>()
            .is_some_and(|c| c.editor_auto_save)
            && file.dirty
            && file.input.is_savable()
            && file.untitled.is_none()
            && file.conflict.is_none()
            && !file.saving
            && file.drawio_flush.is_none()
    }

    fn defer_auto_save_for_save_as(&mut self, id: BufferId) -> bool {
        if let Some(deferred) = self.save_as_prompts.get_mut(&id) {
            *deferred = true;
            true
        } else {
            false
        }
    }

    /// Schedules a debounced Auto save for `id` when `cfg.editor_auto_save` is
    /// enabled. Never touches untitled buffers, buffers with unresolved disk
    /// conflicts, or read-only views, and never triggers Format on save.
    pub fn schedule_auto_save(&mut self, id: BufferId, cx: &mut Context<Self>) {
        if !self
            .buffers
            .get(id)
            .is_some_and(|file| Self::auto_save_eligible(file, cx))
            || self.defer_auto_save_for_save_as(id)
        {
            return;
        }
        let file = self.buffers.get_mut(id).unwrap();
        file.auto_save_seq = file.auto_save_seq.wrapping_add(1);
        let seq = file.auto_save_seq;
        let delay = self.auto_save_delay;
        let window = self.window;
        cx.spawn(async move |editor, cx| {
            cx.background_executor().timer(delay).await;
            let _ = window.update(cx, |_, window, cx| {
                let _ = editor.update(cx, |editor, cx| {
                    editor.run_auto_save(id, seq, window, cx);
                });
            });
        })
        .detach();
    }

    fn run_auto_save(
        &mut self,
        id: BufferId,
        seq: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .buffers
            .get(id)
            .is_some_and(|file| file.auto_save_seq == seq && Self::auto_save_eligible(file, cx))
            || self.defer_auto_save_for_save_as(id)
        {
            return;
        }
        self.save_internal(
            id,
            SaveOptions {
                force: false,
                save_as: None,
                explicit: false,
            },
            Path::new(""),
            window,
            cx,
        );
    }

    pub fn save(
        &mut self,
        id: BufferId,
        force: bool,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_at(id, force, None, root, window, cx);
    }

    pub fn save_at(
        &mut self,
        id: BufferId,
        force: bool,
        save_as: Option<PathBuf>,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_internal(
            id,
            SaveOptions {
                force,
                save_as,
                explicit: true,
            },
            root,
            window,
            cx,
        );
    }

    pub(super) fn save_flushed_drawio(
        &mut self,
        id: BufferId,
        (force, save_as, explicit): (bool, Option<PathBuf>, bool),
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !explicit
            && (!self
                .buffers
                .get(id)
                .is_some_and(|file| Self::auto_save_eligible(file, cx))
                || self.defer_auto_save_for_save_as(id))
        {
            if let Some(file) = self.buffers.get_mut(id) {
                file.drawio_flush_done = false;
            }
            return;
        }
        self.save_internal(
            id,
            SaveOptions {
                force,
                save_as,
                explicit,
            },
            root,
            window,
            cx,
        );
    }

    fn save_internal(
        &mut self,
        id: BufferId,
        opts: SaveOptions,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Read-only content — a picture, database, book or PDF — has no bytes
        // the workbench may write back, so Save and Save As do nothing here.
        if self
            .buffers
            .get(id)
            .is_some_and(|file| !file.input.is_savable())
        {
            return;
        }
        if let Some(file) = self.buffers.get(id) {
            file.input.finish_composition(window, cx);
        }
        let Some(file) = self.buffers.get_mut(id) else {
            return;
        };
        if file.saving {
            if let Some(target) = opts.save_as {
                file.save_as_pending = Some(target);
            } else {
                file.save_pending = true;
            }
            return;
        }
        // A write owns the next attempt. Any already-armed debounce is stale;
        // only a successful completion may schedule newer work from this write.
        file.auto_save_seq = file.auto_save_seq.wrapping_add(1);
        if file.untitled.is_some() && opts.save_as.is_none() {
            if opts.explicit {
                self.save_as(id, root, window, cx);
            }
            return;
        }

        // Format on save runs strictly on explicit saves (Cmd+S / Ctrl+S),
        // never on Auto save, with a bounded timeout and graceful fallback.
        let format_on_save = opts.explicit
            && cx
                .try_global::<lyrel_ui_base::config::Config>()
                .is_some_and(|c| c.editor_format_on_save);
        if format_on_save
            && let Some(input) = self.buffers.get(id).and_then(|f| f.code_editor.clone())
        {
            let (host_id, path, indent) = {
                let f = self.buffers.get(id).unwrap();
                (f.host.id(), f.path.clone(), f.indent)
            };
            let before = input.read(cx).text().clone();
            if let Some(doc) = crate::lsp::LspStore::context_for_capability(
                host_id,
                &path,
                id,
                crate::lsp::LspCapability::Formatting,
                crate::lsp::Freshen::Text(&before),
                Some(window.window_handle()),
                cx,
            ) {
                let Some(identity) = self.save_identity(id, cx) else {
                    return;
                };
                self.buffers.get_mut(id).unwrap().saving = true;
                super::draft::publish_disk(self.buffers.get(id).unwrap(), cx);
                let timeout = self.format_on_save_timeout;
                let request = doc.client.request_within::<lsp_types::request::Formatting>(
                    lsp_types::DocumentFormattingParams {
                        text_document: lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                        options: lsp_types::FormattingOptions {
                            tab_size: indent.size as u32,
                            insert_spaces: !indent.hard_tabs,
                            trim_trailing_whitespace: Some(true),
                            insert_final_newline: Some(true),
                            ..Default::default()
                        },
                        work_done_progress_params: Default::default(),
                    },
                    timeout,
                );
                let encoding = doc.encoding;
                let root = root.to_path_buf();
                cx.spawn_in(window, async move |editor, cx| {
                    let result = request.await;
                    let _ = editor.update_in(cx, |editor, window, cx| {
                        let valid = editor.buffers.get(id).is_some_and(|file| {
                            file.host.id() == identity.host
                                && file.path == identity.path
                                && file.untitled == identity.untitled
                                && document_identity(file, cx) == identity.document
                        });
                        if let Some(file) = editor.buffers.get_mut(id) {
                            file.saving = false;
                            super::draft::publish_disk(file, cx);
                        }
                        if !valid {
                            editor.saves_failed(id);
                            cx.notify();
                            return;
                        }
                        match result {
                            Ok(Some(edits)) if !edits.is_empty() => {
                                input.update(cx, |state, cx| {
                                    if *state.text() == before {
                                        let edits = crate::lsp::convert::edits_to_editor(
                                            &before, &edits, encoding,
                                        );
                                        state.apply_lsp_edits(&edits, window, cx);
                                    }
                                });
                                editor.buffers.note_edit(id, cx);
                            }
                            Ok(_) => {}
                            Err(e) => {
                                log::info!("lsp: format on save fell back to unformatted: {e:#}");
                            }
                        }
                        editor.save_write_now(id, opts, &root, window, cx);
                    });
                })
                .detach();
                cx.notify();
                return;
            }
        }

        self.save_write_now(id, opts, root, window, cx);
    }

    fn save_write_now(
        &mut self,
        id: BufferId,
        opts: SaveOptions,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SaveOptions {
            force,
            save_as,
            explicit,
        } = opts;
        let Some(file) = self.buffers.get_mut(id) else {
            return;
        };
        if file.untitled.is_some() && save_as.is_none() {
            if explicit {
                self.save_as(id, root, window, cx);
            }
            return;
        }
        // A diagram save must write the engine's live model, not the last
        // committed bytes: defer the write through every live surface's sync
        // flush until each request it actually sent is confirmed.
        let flushed = std::mem::take(&mut file.drawio_flush_done);
        if file.input.drawio().is_some() && file.drawio_flush.is_none() && !flushed {
            let has_bytes = file
                .input
                .drawio_document(cx)
                .is_some_and(|document| document.bytes().is_some());
            if !has_bytes {
                // A failed document has no ready bytes to write.
                return;
            }
            let mut views = Vec::new();
            if let Some(primary) = file.input.drawio() {
                views.push(primary.clone());
            }
            for (_, _, view) in file.presentations.drawios().iter() {
                if !views.iter().any(|existing| existing == view) {
                    views.push(view.clone());
                }
            }
            // Every live presentation must flush: a short-circuit would leave
            // an engine whose model is newer than the committed bytes. Each
            // queued request keeps its own ticket, so an earlier commit, a
            // sibling's callback or a previous save cannot release this one.
            let mut tickets = Vec::new();
            let mut refused = None;
            for view in &views {
                if let Some(request) = view.update(cx, |view, _| view.flush()) {
                    tickets.push((view.downgrade(), request));
                }
                if refused.is_none() {
                    refused = view.read(cx).unconfirmed_reason();
                }
            }
            if !tickets.is_empty() || refused.is_some() {
                file.drawio_flush = Some(DrawioFlush {
                    tickets,
                    refused,
                    deadline: std::time::Instant::now() + super::DRAWIO_FLUSH_TIMEOUT,
                    force,
                    target: save_as,
                    explicit,
                });
                cx.notify();
                return;
            }
        }
        // EditorConfig cleanup is part of explicit code saves. Keep background
        // saves and Markdown source (including hard breaks) as edited.
        if explicit && file.input.code().is_some() {
            let text = file.input.text().unwrap().read(cx).text().to_string();
            if let Some(fixed) = lyrel_document::text::apply_save_rules(&text, &file.config) {
                let input = file.input.clone();
                replace_buffer_text(&input, &fixed, window, cx);
            }
        }
        // A programmatic edit and Save can arrive in the same window update,
        // before the editor emits its normal text-change notification.
        super::draft::edit(self.buffers.get_mut(id).unwrap(), cx);
        let captured = match fidelity::SaveContent::capture(self.buffers.get(id).unwrap(), cx) {
            Ok(captured) => captured,
            Err(error) => {
                self.offer_utf8(id, error.unmappable, save_as, window, cx);
                return;
            }
        };
        let identity = self.save_identity(id, cx).unwrap();
        let file = self.buffers.get_mut(id).unwrap();
        file.saving = true;
        let conflict = file.conflict;
        use lyrel_core::host::{DocumentWrite, WriteBaseline};
        let baseline = match (save_as.is_some(), force, conflict, file.disk_version) {
            (true, _, _, _) | (_, true, _, _) => Some(WriteBaseline::Overwrite),
            (_, _, Some(DiskConflict::Deleted), _) => Some(WriteBaseline::Missing),
            (_, _, _, version) => version.map(WriteBaseline::Version),
        };
        let fidelity::SaveContent {
            bytes,
            written,
            format,
            representation,
            revision,
        } = captured;
        file.saving_changes = written != file.saved
            || format != file.saved_format
            || representation != file.saved_representation;
        super::draft::publish_disk(file, cx);
        let submitted = file
            .draft
            .as_ref()
            .and_then(|_| file.input.code())
            .map(|input| input.read(cx).text().clone());
        let host = file.host.clone();
        let target = save_as.clone().unwrap_or_else(|| file.path.clone());
        let directory = target.parent().map(Path::to_path_buf);
        let writer = self
            .document_write_route
            .and_then(|route| route(host.id(), window, cx));
        HostOps::run_in(
            host,
            window,
            cx,
            move |host| {
                let baseline = baseline.ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "the original file version is unavailable; reload or use Save As",
                    )
                })?;
                match writer {
                    Some(write) => write(host, &target, bytes, baseline),
                    None => host.write_document(&target, &bytes, baseline),
                }
            },
            move |editor, outcome, window, cx| {
                let Some(file) = editor.buffers.get_mut(id) else {
                    return;
                };
                file.saving = false;
                file.saving_changes = false;
                let pending = std::mem::take(&mut file.save_pending);
                let next_target = file.save_as_pending.take();
                // A rename or another Save As can change a buffer's identity
                // while I/O is in flight. Its old write cannot clean the new file.
                if file.host.id() != identity.host
                    || file.path != identity.path
                    || file.untitled != identity.untitled
                    || document_identity(file, cx) != identity.document
                {
                    editor.saves_failed(id);
                    // A request queued against the old identity must not be
                    // silently redirected to the renamed/replaced document.
                    cx.notify();
                    return;
                }
                match outcome {
                    Ok(DocumentWrite::Saved { version, mtime }) => {
                        if let Some(target) = save_as.as_ref() {
                            // Adopt the target only after a successful write. A
                            // cancelled/failed Save As keeps the original identity.
                            if editor
                                .buffers
                                .at(identity.host, target)
                                .is_some_and(|other| other != id)
                            {
                                editor.saves_failed(id);
                                cx.notify();
                                return;
                            }
                            let file = editor.buffers.get_mut(id).unwrap();
                            file.path = target.clone();
                            file.untitled = None;
                            file.reload_seq = file.reload_seq.wrapping_add(1);
                            file.reload_request = file.reload_request.wrapping_add(1);
                            file.input.set_highlighter(file.language().to_owned(), cx);
                            let source_only = file
                                .path
                                .extension()
                                .is_some_and(|extension| extension.eq_ignore_ascii_case("mdx"));
                            file.presentations
                                .set_source_only(source_only, &file.input, cx);
                        }
                        let file = editor.buffers.get_mut(id).unwrap();
                        // Retire any disk observation that started before this write completed.
                        file.reload_seq = file.reload_seq.wrapping_add(1);
                        file.disk_mtime = mtime;
                        file.disk_version = Some(version);
                        file.saved = written;
                        file.saved_format = format;
                        file.saved_representation = representation;
                        if save_as.is_some() || file.conflict == conflict {
                            file.conflict = None;
                        }
                        buffers::EditorBuffers::refresh_dirty(file, cx);
                        if let Some(submitted) = submitted {
                            super::draft::note_saved(file, submitted, cx);
                        }
                        if editor.buffers.get(id).is_some_and(|file| {
                            file.dirty
                                || revision.is_some_and(|saved_revision| {
                                    file.input.source_edit_revision(cx) != Some(saved_revision)
                                })
                        }) {
                            // New edits/representation changes retire this close.
                            // A later save is not consent to close that newer work.
                            editor.saves_failed(id);
                        }
                        editor.on_saved(id, identity.host, directory, cx);
                        if save_as.is_some() {
                            cx.emit(EditorPanelEvent::IdentityChanged);
                        }
                        if let Some(target) = next_target {
                            editor.save_to(id, target, window, cx);
                        } else if pending {
                            editor.save(id, false, Path::new(""), window, cx);
                        } else {
                            let ready = editor.take_saved_intents();
                            for intent in ready {
                                cx.emit(EditorPanelEvent::Continue(intent));
                            }
                            // Edits during the write were compared with the old
                            // baseline (including undo back to it). Use the new
                            // dirty state and start one fresh debounce.
                            editor.schedule_auto_save(id, cx);
                        }
                    }
                    Ok(DocumentWrite::Conflict { mtime }) => {
                        file.conflict = Some(DiskConflict::Changed(mtime, None));
                        super::draft::publish_disk(file, cx);
                        editor.saves_failed(id);
                        if let Some(target) = next_target {
                            editor.save_to(id, target, window, cx);
                        } else if explicit || pending {
                            editor.ask_save_strategy(id, None, window, cx);
                        }
                    }
                    Err(error) => {
                        super::draft::publish_disk(file, cx);
                        let context = t_fmt(L10nKey::EditorSaveFailed, &[("name", &file.label())]);
                        if let Some(target) = next_target {
                            editor.saves_failed(id);
                            editor.save_to(id, target, window, cx);
                        } else if explicit
                            && !force
                            && error.kind() == std::io::ErrorKind::Unsupported
                        {
                            editor.saves_failed(id);
                            editor.ask_save_strategy(id, Some(&error.to_string()), window, cx);
                        } else {
                            HostOps::notify_err(window, cx, &context, &error);
                            editor.saves_failed(id);
                        }
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// A finished save: the gutter re-fetches, the panel re-derives its edit
    /// state, and the shell hears about it for LSP and SCM.
    fn on_saved(
        &mut self,
        id: BufferId,
        host: HostId,
        directory: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.gutter_refetch(id);
        self.buffer_changed(id, cx);
        cx.emit(EditorPanelEvent::BufferSaved {
            id,
            host,
            directory,
        });
    }

    pub(super) fn ask_save_strategy(
        &mut self,
        id: BufferId,
        problem: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(identity) = self.save_identity(id, cx) else {
            return;
        };
        let name = self.buffers.get(id).unwrap().label();
        let title = if problem.is_some() {
            L10nKey::EditorSaveFailed
        } else {
            L10nKey::EditorSaveConflictTitle
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &t_fmt(title, &[("name", &name)]),
            Some(problem.unwrap_or_else(|| t(L10nKey::EditorSaveConflictBody))),
            &[
                gpui_kit::PromptButton::new(t(L10nKey::EditorOverwrite)),
                gpui_kit::PromptButton::new(t(L10nKey::EditorSaveAsAction)),
                gpui_kit::PromptButton::cancel(t(L10nKey::Cancel)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let choice = answer.await;
            let _ = view.update_in(cx, |editor, window, cx| {
                if !editor.accepts_prompt(&identity, cx) {
                    return;
                }
                match choice {
                    Ok(0) => editor.save(id, true, Path::new(""), window, cx),
                    Ok(1) => editor.save_as(id, Path::new(""), window, cx),
                    _ => cx.emit(EditorPanelEvent::FocusDocument),
                }
            });
        })
        .detach();
    }

    fn offer_utf8(
        &mut self,
        id: BufferId,
        unmappable: char,
        target: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(identity) = self.save_identity(id, cx) else {
            return;
        };
        let file = self.buffers.get(id).unwrap();
        let name = file.label();
        // Only documents with a text format reach the encoding prompt.
        let encoding = file.format(cx).expect("text document").encoding_label();
        self.saves_failed(id);
        let answer = window.prompt(
            PromptLevel::Warning,
            &t_fmt(
                L10nKey::EditorEncodeFailedTitle,
                &[("name", &name), ("encoding", encoding)],
            ),
            Some(&t_fmt(
                L10nKey::EditorEncodeFailedBody,
                &[("ch", &unmappable.to_string()), ("encoding", encoding)],
            )),
            &lyrel_ui_base::dialog::confirm_answers(
                t(L10nKey::EditorSaveAsUtf8),
                t(L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let choice = answer.await;
            let _ = view.update_in(cx, |editor, window, cx| {
                if !editor.accepts_prompt(&identity, cx) {
                    return;
                }
                if matches!(choice, Ok(0)) {
                    let file = editor.buffers.get_mut(id).unwrap();
                    file.set_format(
                        TextFormat {
                            line_ending: file.format(cx).expect("text document").line_ending,
                            ..TextFormat::default()
                        },
                        cx,
                    );
                    editor.save_at(id, false, target, Path::new(""), window, cx);
                } else {
                    cx.emit(EditorPanelEvent::FocusDocument);
                }
            });
        })
        .detach();
    }

    pub fn save_as(
        &mut self,
        id: BufferId,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A read-only picture must not open a path picker it can never write
        // through: Save As is about bytes this document does not have.
        if self
            .buffers
            .get(id)
            .is_some_and(|file| !file.input.is_savable())
        {
            return;
        }
        if self.save_as_prompts.contains_key(&id) {
            return;
        }
        let Some(identity) = self.save_identity(id, cx) else {
            return;
        };
        let file = self.buffers.get(id).unwrap();
        let suggested = if file.untitled.is_some() {
            let extension = if file.input.markdown().is_some() {
                "md"
            } else if file.input.svg().is_some() {
                "svg"
            } else if file.input.yaml().is_some() {
                "yaml"
            } else if file.input.toml().is_some() {
                "toml"
            } else {
                "txt"
            };
            PathBuf::from(format!("{}.{extension}", file.label()))
        } else {
            PathBuf::from(file.label().to_string())
        };
        let dir = if file.untitled.is_none() {
            lyrel_core::host::path::parent(&file.path, file.host.separator())
                .unwrap_or_else(|| root.to_path_buf())
        } else {
            root.to_path_buf()
        };
        if !file.host.id().is_local() {
            let initial = if dir.as_os_str().is_empty() {
                suggested
            } else {
                file.host.join(&dir, &suggested.to_string_lossy())
            };
            self.open_bar(
                BarKind::SaveAs { id },
                initial.display().to_string(),
                window,
                cx,
            );
            return;
        }
        let dir = if dir.as_os_str().is_empty() {
            dirs_home()
        } else {
            dir
        };
        self.save_as_prompts.insert(id, false);
        let answer = cx.prompt_for_new_path(&dir, suggested.to_str());
        cx.spawn_in(window, async move |view, cx| {
            let result = answer.await;
            let _ = view.update_in(cx, |editor, window, cx| {
                let Some(deferred) = editor.take_save_as_prompt(&identity, cx) else {
                    return;
                };
                if let Ok(Ok(Some(path))) = result {
                    editor.save_to(id, path, window, cx);
                } else {
                    editor.saves_failed(id);
                    if deferred {
                        editor.schedule_auto_save(id, cx);
                    }
                    cx.emit(EditorPanelEvent::FocusDocument);
                }
            });
        })
        .detach();
    }

    fn take_save_as_prompt(&mut self, identity: &SaveIdentity, cx: &gpui_kit::App) -> Option<bool> {
        if self.prompt_epoch != identity.epoch {
            return None;
        }
        let deferred = self.save_as_prompts.remove(&identity.id)?;
        self.accepts_prompt(identity, cx).then_some(deferred)
    }

    fn save_to(
        &mut self,
        id: BufferId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.buffers.get(id) else {
            return;
        };
        if self
            .buffers
            .at(file.host.id(), &path)
            .is_some_and(|other| other != id)
            || super::draft::is_open_elsewhere(file, &path, cx)
        {
            self.saves_failed(id);
            window.notify_app(
                t_fmt(
                    L10nKey::EditorAlreadyOpen,
                    &[("path", &path.display().to_string())],
                ),
                cx,
            );
            return;
        }
        self.save_at(id, true, Some(path), Path::new(""), window, cx);
    }

    pub fn open_bar(
        &mut self,
        kind: BarKind,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = match kind {
            BarKind::GoToLine { id } | BarKind::SaveAs { id } | BarKind::Rename { id, .. } => id,
        };
        let Some(identity) = self.save_identity(id, cx) else {
            return;
        };
        self.dismiss_bar(cx);
        if matches!(kind, BarKind::SaveAs { .. }) {
            self.save_as_prompts.insert(id, false);
        }
        let placeholder = match kind {
            BarKind::GoToLine { id } => {
                let total = self
                    .buffers
                    .get(id)
                    .and_then(|file| file.input.text().map(|t| t.read(cx).text().lines_len()))
                    .unwrap_or(1);
                t_fmt(
                    L10nKey::EditorGoToLinePlaceholder,
                    &[("total", &total.to_string())],
                )
            }
            BarKind::SaveAs { .. } => t(L10nKey::EditorSaveAsPlaceholder).to_string(),
            BarKind::Rename { .. } => t_fmt(L10nKey::LspRenamePlaceholder, &[("name", &initial)]),
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            move |editor, _, event, window, cx| match event {
                InputEvent::Change => {
                    if editor
                        .bar
                        .as_mut()
                        .is_some_and(|bar| bar.error.take().is_some())
                    {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    editor.submit_bar(window, cx);
                }
                InputEvent::Blur
                    if editor
                        .bar
                        .as_ref()
                        .is_some_and(|bar| !matches!(bar.kind, BarKind::SaveAs { .. })) =>
                {
                    editor.dismiss_bar(cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        input.update(cx, |input, cx| input.focus(window, cx));
        self.bar = Some(EditorBar {
            kind,
            identity,
            input,
            error: None,
            _sub: sub,
        });
        cx.notify();
    }

    pub fn dismiss_bar(&mut self, cx: &mut Context<Self>) {
        if let Some(bar) = self.bar.take()
            && let BarKind::SaveAs { id } = bar.kind
            && let Some(deferred) = self.take_save_as_prompt(&bar.identity, cx)
        {
            self.saves_failed(id);
            if deferred {
                self.schedule_auto_save(id, cx);
            }
        }
    }

    pub fn has_bar(&self) -> bool {
        self.bar.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bar_error(&self) -> Option<&str> {
        self.bar.as_ref().and_then(|b| b.error.as_deref())
    }

    #[cfg(test)]
    pub fn bar_input_value(&self, cx: &gpui_kit::App) -> Option<String> {
        self.bar.as_ref().map(|b| b.input_value(cx))
    }

    /// Ask the workbench shell to open the shared remote directory browser for
    /// the active remote Save As bar.
    pub fn browse_save_as_directory(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = self.bar.as_ref() else {
            return;
        };
        let BarKind::SaveAs { id } = bar.kind else {
            return;
        };
        let Some(file) = self.buffers.get(id) else {
            return;
        };
        let host = file.host.clone();
        let windows_paths = host.separator() == '\\';
        let current_text = bar.input.read(cx).value().trim().to_string();
        let start = if !current_text.is_empty() && host.is_absolute(Path::new(&current_text)) {
            remote_path_parent(&current_text, windows_paths)
        } else if file.untitled.is_none() {
            remote_path_parent(&file.path.to_string_lossy(), windows_paths)
        } else {
            None
        };
        cx.emit(EditorPanelEvent::BrowseSaveAsDirectory { id, host, start });
    }

    /// Apply a directory picked from the shared remote directory browser to the
    /// open Save As bar, preserving the current filename and clearing any
    /// validation error.
    pub fn apply_save_as_directory(
        &mut self,
        id: BufferId,
        directory: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((identity, input)) = self.bar.as_ref().and_then(|bar| match bar.kind {
            BarKind::SaveAs { id: bar_id } if bar_id == id => {
                Some((bar.identity.clone(), bar.input.clone()))
            }
            _ => None,
        }) else {
            return;
        };
        if !self.accepts_prompt(&identity, cx) {
            return;
        }
        let Some(file) = self.buffers.get(id) else {
            return;
        };
        let host = file.host.clone();
        let windows_paths = host.separator() == '\\';
        let current_text = input.read(cx).value().trim().to_string();
        let filename = remote_path_filename(&current_text, windows_paths)
            .unwrap_or_else(|| suggested_save_as_name(file));
        let joined = host.join(&directory, &filename);
        let value = joined.to_string_lossy().into_owned();
        input.update(cx, |state, cx| {
            state.set_value(value, window, cx);
            state.focus(window, cx);
        });
        if let Some(bar) = self.bar.as_mut() {
            bar.error = None;
        }
        cx.notify();
    }

    pub fn bar_has_focus(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.bar.as_ref().is_some_and(|bar| {
            bar.input
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        })
    }

    fn submit_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = self.bar.as_ref() else {
            return;
        };
        let identity = bar.identity.clone();
        let kind = bar.kind;
        let input = bar.input.clone();
        if !self.accepts_prompt(&identity, cx) {
            self.dismiss_bar(cx);
            cx.emit(EditorPanelEvent::FocusDocument);
            return;
        }
        let text = input.read(cx).value().to_string();
        match kind {
            BarKind::GoToLine { id } => {
                let Some((line, column)) = parse_line_target(&text) else {
                    return;
                };
                self.bar = None;
                cx.emit(EditorPanelEvent::GoToLineRequested { id, line, column });
            }
            BarKind::Rename { id, offset } => {
                let name = text.trim().to_string();
                if name.is_empty() {
                    return;
                }
                self.bar = None;
                cx.emit(EditorPanelEvent::RenameRequested { id, offset, name });
            }
            BarKind::SaveAs { id } => {
                let trimmed = text.trim();
                let Some(file) = self.buffers.get(id) else {
                    return;
                };
                let host = file.host.clone();
                if trimmed.is_empty() {
                    if let Some(bar) = self.bar.as_mut() {
                        bar.error = Some(t(L10nKey::EditorSaveAsEmptyPath).into());
                    }
                    cx.notify();
                    return;
                }
                let path = PathBuf::from(trimmed);
                if !host.is_absolute(&path) {
                    if let Some(bar) = self.bar.as_mut() {
                        bar.error = Some(t(L10nKey::EditorSaveAsRelativePath).into());
                    }
                    cx.notify();
                    return;
                }
                self.bar = None;
                let check = path.clone();
                HostOps::run_in(
                    host,
                    window,
                    cx,
                    move |host| host.exists(&check),
                    move |editor, exists, window, cx| {
                        if !editor.accepts_prompt(&identity, cx) {
                            let _ = editor.take_save_as_prompt(&identity, cx);
                            return;
                        }
                        if !exists {
                            let _ = editor.take_save_as_prompt(&identity, cx);
                            editor.save_to(id, path, window, cx);
                            return;
                        }
                        let answer = window.prompt(
                            PromptLevel::Warning,
                            &t_fmt(
                                L10nKey::EditorReplaceExisting,
                                &[("path", &path.display().to_string())],
                            ),
                            None,
                            &lyrel_ui_base::dialog::confirm_answers(
                                t(L10nKey::EditorReplace),
                                t(L10nKey::Cancel),
                            ),
                            cx,
                        );
                        cx.spawn_in(window, async move |view, cx| {
                            let choice = answer.await;
                            let _ = view.update_in(cx, |editor, window, cx| {
                                let Some(deferred) = editor.take_save_as_prompt(&identity, cx)
                                else {
                                    return;
                                };
                                if matches!(choice, Ok(0)) {
                                    editor.save_to(id, path, window, cx);
                                } else {
                                    editor.saves_failed(id);
                                    if deferred {
                                        editor.schedule_auto_save(id, cx);
                                    }
                                    cx.emit(EditorPanelEvent::FocusDocument);
                                }
                            });
                        })
                        .detach();
                    },
                );
                cx.notify();
                cx.emit(EditorPanelEvent::FocusDocument);
            }
        }
    }

    /// Asks about unsaved buffers before `then` goes ahead. Returns `true`
    /// when there was something to ask about: the caller stops there, and the
    /// answer carries the close on — after saving, after discarding, or not
    /// at all.
    pub fn guard_unsaved(
        &mut self,
        ids: Vec<BufferId>,
        then: AfterUnsaved,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if ids.is_empty() {
            return false;
        }
        if self.unsaved_prompt_open {
            return true;
        }
        self.unsaved_prompt_open = true;
        let epoch = self.prompt_epoch;
        let identities: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                let identity = self.save_identity(*id, cx)?;
                Some((identity, self.buffers.get(*id)?.edit_seq))
            })
            .collect();
        let names: Vec<_> = ids
            .iter()
            .filter_map(|id| self.buffers.get(*id).map(OpenFile::label))
            .collect();
        let title = match names.as_slice() {
            [name] => t_fmt(L10nKey::EditorUnsavedChanges, &[("name", name)]),
            _ => t_fmt(
                L10nKey::EditorUnsavedChangesMany,
                &[("count", &names.len().to_string())],
            ),
        };
        let mut body: Vec<_> = names.iter().take(8).map(ToString::to_string).collect();
        if names.len() > 8 {
            body.push("…".into());
        }
        let body = (names.len() > 1).then(|| body.join("\n"));
        let root = root.to_path_buf();
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            body.as_deref(),
            &[
                gpui_kit::PromptButton::ok(if names.len() > 1 {
                    t(L10nKey::EditorSaveAll)
                } else {
                    t(L10nKey::Save)
                }),
                gpui_kit::PromptButton::cancel(t(L10nKey::Cancel)),
                gpui_kit::PromptButton::ok(t(L10nKey::EditorDiscard)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let choice = answer.await;
            let _ = view.update_in(cx, |editor, window, cx| {
                if editor.prompt_epoch != epoch {
                    return;
                }
                editor.unsaved_prompt_open = false;
                // A missing, moved or edited buffer is no longer the one
                // displayed by the prompt. In particular do not discard it.
                if identities.len() != ids.len()
                    || identities.iter().any(|(identity, edit_seq)| {
                        !editor.accepts_prompt(identity, cx)
                            || editor.buffers.get(identity.id).unwrap().edit_seq != *edit_seq
                    })
                {
                    cx.emit(EditorPanelEvent::FocusDocument);
                    return;
                }
                match choice {
                    Ok(0) => {
                        editor.waiters.push(SaveWaiter {
                            ids: ids.clone(),
                            then,
                        });
                        for id in ids {
                            editor.save(id, false, &root, window, cx);
                        }
                    }
                    Ok(2) => {
                        cx.emit(EditorPanelEvent::BuffersDiscarded { ids: ids.clone() });
                        cx.emit(EditorPanelEvent::Continue(then));
                    }
                    _ => {
                        cx.emit(EditorPanelEvent::FocusDocument);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        true
    }

    fn take_saved_intents(&mut self) -> Vec<AfterUnsaved> {
        let (ready, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiters)
            .into_iter()
            .partition(|waiter| {
                waiter.ids.iter().all(|id| {
                    self.buffers.get(*id).is_some_and(|file| {
                        !file.dirty
                            && !file.saving
                            && file.untitled.is_none()
                            && file.conflict.is_none()
                            && !self.save_as_prompts.contains_key(id)
                    })
                })
            });
        self.waiters = waiting;
        ready.into_iter().map(|waiter| waiter.then).collect()
    }

    pub fn saves_failed(&mut self, id: BufferId) {
        self.waiters.retain(|waiter| !waiter.ids.contains(&id));
    }

    pub fn forget_saved_buffer(&mut self, id: BufferId) {
        self.saves_failed(id);
        self.save_as_prompts.remove(&id);
        if self.bar.as_ref().is_some_and(|bar| match bar.kind {
            BarKind::GoToLine { id: target }
            | BarKind::SaveAs { id: target }
            | BarKind::Rename { id: target, .. } => target == id,
        }) {
            self.bar = None;
        }
    }

    pub fn render_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.bar.as_ref()?;
        let label = match bar.kind {
            BarKind::GoToLine { .. } => t(L10nKey::EditorGoToLine),
            BarKind::SaveAs { .. } => t(L10nKey::EditorSaveAs),
            BarKind::Rename { .. } => t(L10nKey::LspRenameSymbol),
        };
        let is_save_as = matches!(bar.kind, BarKind::SaveAs { .. });
        let input = bar.input.clone();
        let error = bar.error.clone();
        let mut row = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .child(div().flex_1().min_w_0().child(Input::new(&input).small()));
        if is_save_as {
            row = row.child(
                Button::new("editor-save-as-browse")
                    .ghost()
                    .small()
                    .label(t(L10nKey::EditorSaveAsBrowse))
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.browse_save_as_directory(cx);
                    })),
            );
        }
        let mut container = v_flex()
            .flex_none()
            .w_full()
            .gap_1()
            .px(px(lyrel_ui_base::display::CONTENT_INSET))
            .py_1()
            .border_b_1()
            .border_color(cx.theme().sidebar_border)
            .text_sm()
            .child(row);
        if let Some(error) = error {
            container = container.child(
                div()
                    .id("editor-bar-error")
                    .test_support()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(error),
            );
        }
        Some(container.into_any_element())
    }
}

fn suggested_save_as_name(file: &OpenFile) -> String {
    if file.untitled.is_some() {
        let extension = if file.input.markdown().is_some() {
            "md"
        } else if file.input.svg().is_some() {
            "svg"
        } else if file.input.yaml().is_some() {
            "yaml"
        } else if file.input.toml().is_some() {
            "toml"
        } else {
            "txt"
        };
        format!("{}.{extension}", file.label())
    } else {
        file.label().to_string()
    }
}

fn remote_path_parent(path: &str, windows_paths: bool) -> Option<PathBuf> {
    let sep = if windows_paths { '\\' } else { '/' };
    lyrel_protocol::host::path::parent(Path::new(path), sep)
}

fn remote_path_filename(path: &str, windows_paths: bool) -> Option<String> {
    let sep = if windows_paths { '\\' } else { '/' };
    if path.is_empty()
        || path
            .chars()
            .next_back()
            .is_some_and(|c| lyrel_protocol::host::path::is_sep(c, sep))
    {
        return None;
    }
    lyrel_protocol::host::path::file_name(Path::new(path), sep)
}
