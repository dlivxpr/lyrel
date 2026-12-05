use super::pdf_document::{PdfDocument, PdfLoaded, PdfView};
use super::sqlite_document::{SqliteDocument, SqliteView};
use super::*;
use lyrel_core::core::session::WorkspaceId;
use lyrel_core::host::DocumentVersion;
use lyrel_core::host::read::{is_file_changed, read_file_segmented};
use lyrel_core::host::sqlite::{SqliteCancel, SqliteOpened};
use lyrel_core::host::transfer::CancelToken;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Pictures are not text: the workbench image budget is `markdown::images`'.
const IMAGE_MAX_BYTES: u64 = markdown::images::MAX_BYTES;
use super::book_document::{self, BookDocument, BookOpen, LoadedBook};
use super::book_view::BookView;
use super::drawio_document::{DrawioDocument, DrawioView};
use lyrel_document::drawio;
use std::sync::Arc;
/// PDFs share the owning Host's bounded versioned read and the same 32 MiB
/// input ceiling; parsing never raises the text or control-frame limits.
const PDF_MAX_BYTES: u64 = markdown::images::MAX_BYTES;
use super::image_document::{ImageDocument, ImageOutcome, ImageView};
use super::json_document::JsonShell;
use super::toml_document::{TomlDocument, TomlMode, TomlShell, TomlView};
use super::xml_document::{XmlDocument, XmlMode, XmlShell, XmlView};
use super::yaml_document::{YamlDocument, YamlMode, YamlShell, YamlView};
use lyrel_document::json::projection::JsonFormat;
use markdown::images;
use markdown::images::ImageFormat;

const RELOAD_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

/// How far up the tree to look for `.editorconfig` files. Each level is one
/// round trip on a remote host, and a project nested deeper than this without
/// a `root = true` somewhere above it is not one worth stalling an open for.
const EDITORCONFIG_DEPTH: usize = 16;

/// Document identity and I/O lifetime. Tabs only retain presentation relations;
/// replacing an editing presentation does not replace the document.
/// What one deferred draw.io save turned into: a confirmed engine revision
/// ready to write, a refusal that must fail visibly, or a flush that never
/// arrived.
pub enum DrawioFlushReadiness {
    Confirmed {
        force: bool,
        target: Option<PathBuf>,
        explicit: bool,
    },
    Rejected {
        reason: SharedString,
    },
    Expired,
}

/// Every live draw.io presentation for one buffer, primary first. The weak
/// ticket uses this shape too; strong handles here are only for one frame.
fn drawio_views(file: &OpenFile) -> Vec<Entity<DrawioView>> {
    let mut views = Vec::new();
    if let Some(primary) = file.input.drawio() {
        views.push(primary.clone());
    }
    for (_, _, view) in file.presentations.drawios() {
        if !views.contains(&view) {
            views.push(view);
        }
    }
    views
}

/// Whether any canvas of this buffer holds a model the document refused.
fn drawio_has_unconfirmed_changes(file: &OpenFile, cx: &gpui_kit::App) -> bool {
    drawio_views(file)
        .iter()
        .any(|view| view.read(cx).has_unconfirmed_changes())
}

pub struct EditorBuffers {
    files: Vec<OpenFile>,
    next_untitled: u32,
    open_seq: u64,
    context_epoch: u64,
    pending: HashMap<(TabId, HostId, PathBuf), u64>,
    foreground: HashMap<TabId, u64>,
    watch: Option<Arc<WatchSub>>,
    watch_host: Option<SharedHost>,
    watch_generation: u64,
    watch_refresh: bool,
    watch_opening: bool,
    watch_busy: bool,
    watch_dirty: bool,
    watched_dirs: HashSet<PathBuf>,
    watched_files: HashSet<PathBuf>,
    events_tx: smol::channel::Sender<WatchBatch>,
}

struct WatchBatch {
    generation: u64,
    paths: Vec<PathBuf>,
}

/// The workbench supplies only identities and verifies they still exist.
#[derive(Clone, Copy)]
pub struct OpenTarget {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub group: Option<split::GroupId>,
    pub window_host: HostId,
    pub origin: Option<(BufferId, u64)>,
    pub origin_epoch: Option<(HostId, u64)>,
    /// The editor context epoch at open time: a completion that arrives
    /// after a context switch is stale and must not land.
    pub context_epoch: u64,
}

pub(super) enum OpenResult {
    Opened {
        id: BufferId,
        created: bool,
        front: bool,
    },
    Failed {
        host: HostId,
        error: EditorOpenError,
    },
}

type Access<E> = fn(&mut E) -> &mut EditorBuffers;
type Edited<E> = fn(&mut E, BufferId, &mut Context<E>);
type ValidTarget<E> = fn(&E, OpenTarget, &gpui_kit::App) -> bool;
type Opened<E> = fn(&mut E, OpenTarget, OpenResult, &mut Window, &mut Context<E>);

impl EditorBuffers {
    pub fn new(window: &Window, cx: &mut Context<EditorPanelState>) -> Self {
        let (tx, rx) = smol::channel::unbounded::<WatchBatch>();
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(first) = rx.recv().await {
                cx.background_executor().timer(RELOAD_DEBOUNCE).await;
                let mut batches = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batches.push(more);
                }
                if view
                    .update_in(cx, |view, window, cx| {
                        let mut paths = HashSet::new();
                        for batch in batches {
                            if batch.generation == view.buffers.watch_generation {
                                paths.extend(batch.paths);
                            }
                        }
                        for path in paths {
                            if view.buffers.watched_files.contains(&path) {
                                view.buffers.external_change(&path, window, cx);
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            files: Vec::new(),
            next_untitled: 1,
            open_seq: 0,
            context_epoch: 0,
            pending: HashMap::new(),
            foreground: HashMap::new(),
            watch: None,
            watch_host: None,
            watch_generation: 0,
            watch_refresh: false,
            watch_opening: false,
            watch_busy: false,
            watch_dirty: false,
            watched_dirs: HashSet::new(),
            watched_files: HashSet::new(),
            events_tx: tx,
        }
    }

    pub fn context_epoch(&self) -> u64 {
        self.context_epoch
    }

    pub fn invalidate_context(&mut self) {
        self.context_epoch = self.context_epoch.wrapping_add(1);
        self.pending.clear();
        self.foreground.clear();
        self.watch_generation = self.watch_generation.wrapping_add(1);
        self.watch = None;
        self.watch_host = None;
        self.watch_opening = false;
        self.watch_busy = false;
        self.watch_dirty = false;
        self.watched_files.clear();
        self.watched_dirs.clear();
        self.watch_refresh = true;
        for file in &mut self.files {
            file.reload_seq = file.reload_seq.wrapping_add(1);
            file.reload_request = file.reload_request.wrapping_add(1);
        }
    }

    pub fn take_watch_refresh(&mut self) -> bool {
        std::mem::take(&mut self.watch_refresh)
    }

    pub fn forget_tab(&mut self, tab: TabId) {
        self.foreground.remove(&tab);
    }

    pub fn get(&self, id: BufferId) -> Option<&OpenFile> {
        self.files.iter().find(|file| file.id() == id)
    }

    /// 测试等监视装上再改文件,不然外部变化没有观察者。
    #[cfg(any(test, feature = "test-support"))]
    pub fn watching(&self) -> bool {
        self.watch.is_some()
    }

    /// 测试中等待进行中的打开全部落定,再断言后续状态。
    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn get_mut(&mut self, id: BufferId) -> Option<&mut OpenFile> {
        self.files.iter_mut().find(|file| file.id() == id)
    }

    pub fn at(&self, host: HostId, path: &Path) -> Option<BufferId> {
        self.files
            .iter()
            .find(|file| file.is_at(host, path))
            .map(OpenFile::id)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, OpenFile> {
        self.files.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn remove(&mut self, id: BufferId) {
        self.files.retain(|file| file.id() != id);
    }

    pub fn next_untitled(&mut self) -> u32 {
        let number = self.next_untitled;
        self.next_untitled += 1;
        number
    }

    pub fn is_dirty(&self, host: HostId, path: &Path) -> bool {
        self.files
            .iter()
            .any(|file| file.dirty && file.is_at(host, path))
    }

    pub fn record_input_edits(
        &mut self,
        id: BufferId,
        edits: &[(
            gpui_kit::component::input::InputEdit,
            gpui_kit::component::Rope,
        )],
    ) {
        if let Some(file) = self.get_mut(id) {
            file.pending_lsp_edits.extend_from_slice(edits);
        }
    }

    pub fn take_pending_lsp_edits(
        &mut self,
        id: BufferId,
    ) -> Vec<(
        gpui_kit::component::input::InputEdit,
        gpui_kit::component::Rope,
    )> {
        self.get_mut(id)
            .map(|file| std::mem::take(&mut file.pending_lsp_edits))
            .unwrap_or_default()
    }

    pub fn note_edit(&mut self, id: BufferId, cx: &mut gpui_kit::App) {
        let Some(file) = self.get_mut(id) else { return };
        if file.input.is_savable() {
            file.edit_seq = file.edit_seq.wrapping_add(1);
            file.reload_seq = file.reload_seq.wrapping_add(1);
            Self::refresh_dirty(file, cx);
            super::draft::edit(file, cx);
        }
    }

    pub(super) fn refresh_dirty(file: &mut OpenFile, cx: &gpui_kit::App) {
        if file.input.drawio().is_some() {
            // Engine commits already landed on the document; its content
            // digest carries undo-to-saved semantics, so editing back to the
            // last-written bytes reads clean again. A canvas whose commit was
            // refused still holds newer work: it is unsaved even when the
            // document bytes equal the file.
            let unconfirmed = drawio_has_unconfirmed_changes(file, cx);
            file.dirty = unconfirmed
                || file
                    .input
                    .drawio_document(cx)
                    .is_some_and(|document| document.fingerprint() != file.saved);
            return;
        }
        let Some(text) = file.input.text() else {
            return;
        };
        let input = text.read(cx);
        let text = input.text();
        let len = text.len();
        let same =
            len == file.saved.len && Fingerprint::of_chunks(len, text.chunks()) == file.saved;
        file.dirty = !same
            || file.format(cx) != Some(file.saved_format)
            || file.representation_fingerprint(cx) != file.saved_representation;
    }

    /// Once a frame for each draw.io buffer: engine commits already landed
    /// on the document, so only the dirty comparison needs a sweep here. The
    /// returned views carry pending workbench requests (the engine's own
    /// Ctrl+S); the caller drains them through the same Host save path.
    pub fn drawio_pending(
        &mut self,
        cx: &gpui_kit::App,
    ) -> Vec<(BufferId, Vec<Entity<DrawioView>>)> {
        let mut pending = Vec::new();
        for file in &mut self.files {
            let Some(primary) = file.input.drawio().cloned() else {
                continue;
            };
            let unconfirmed = drawio_has_unconfirmed_changes(file, cx);
            if let Some(document) = file.input.drawio_document(cx) {
                file.dirty = unconfirmed || document.fingerprint() != file.saved;
            }
            let mut views = vec![primary];
            for (_, _, view) in file.presentations.drawios().iter() {
                if !views.iter().any(|existing| existing == view) {
                    views.push(view.clone());
                }
            }
            pending.push((file.id(), views));
        }
        pending
    }

    /// Resolves deferred draw.io saves. A save wrote a sync request to every
    /// live presentation; it writes only once each of those exact requests is
    /// confirmed. A page refusal fails the save at once; a request whose
    /// session was replaced no longer owns newer bytes. The deadline is not
    /// permission to write older bytes, so an unanswered request expires.
    pub fn take_drawio_flush_resolutions(
        &mut self,
        cx: &gpui_kit::App,
    ) -> Vec<(BufferId, DrawioFlushReadiness)> {
        use super::drawio_document::SyncResolution;

        let now = std::time::Instant::now();
        let mut ready = Vec::new();
        for file in &mut self.files {
            let Some(flush) = file.drawio_flush.clone() else {
                continue;
            };
            if let Some(reason) = flush.refused {
                file.drawio_flush = None;
                ready.push((file.id(), DrawioFlushReadiness::Rejected { reason }));
                continue;
            }
            let mut pending = false;
            let mut rejected = None;
            for (view, request) in &flush.tickets {
                let Some(view) = view.upgrade() else {
                    continue;
                };
                match view.read(cx).sync_resolution(*request) {
                    SyncResolution::Pending => pending = true,
                    SyncResolution::Confirmed => {}
                    SyncResolution::Rejected(reason) => rejected = Some(reason),
                    SyncResolution::Retired => {}
                }
            }
            // A confirmation only proves the page accepted *its* POST; the
            // document may still have refused the bytes (parse or size), in
            // which case the canvas holds newer, unsaved work.
            if rejected.is_none()
                && !pending
                && let Some(reason) = flush
                    .tickets
                    .iter()
                    .filter_map(|(view, _)| view.upgrade())
                    .find_map(|view| view.read(cx).unconfirmed_reason())
            {
                rejected = Some(reason);
            }
            if rejected.is_none() && pending && now < flush.deadline {
                continue;
            }
            file.drawio_flush = None;
            if let Some(reason) = rejected {
                ready.push((file.id(), DrawioFlushReadiness::Rejected { reason }));
            } else if !pending {
                // This save already waited for the engines: the re-entered
                // write must not flush again, or it would never reach disk.
                file.drawio_flush_done = true;
                ready.push((
                    file.id(),
                    DrawioFlushReadiness::Confirmed {
                        force: flush.force,
                        target: flush.target,
                        explicit: flush.explicit,
                    },
                ));
            } else {
                ready.push((file.id(), DrawioFlushReadiness::Expired));
            }
        }
        ready
    }

    /// Loading is host-bound; the target guard runs before allocating a buffer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open<E: gpui_kit::EventEmitter<super::EditorPanelEvent> + 'static>(
        &mut self,
        host: SharedHost,
        path: &Path,
        cursor: Option<Position>,
        target: OpenTarget,
        window: &mut Window,
        cx: &mut Context<E>,
        access: Access<E>,
        edited: Edited<E>,
        valid: ValidTarget<E>,
        opened: Opened<E>,
    ) -> Option<BufferId> {
        let key = (target.tab, host.id(), path.to_path_buf());
        self.pending.remove(&key);
        self.open_seq = self.open_seq.wrapping_add(1);
        let seq = self.open_seq;
        self.foreground.insert(target.tab, seq);
        if let Some(id) = self.at(host.id(), path) {
            self.place_cursor(id, cursor, target, window, cx);
            return Some(id);
        }
        self.pending.insert(key.clone(), seq);
        let requested = path.to_path_buf();
        let guard_host = host.clone();
        HostOps::run_in(
            host.clone(),
            window,
            cx,
            move |h| load_file(h, requested),
            move |view, result, window, cx| {
                let current = access(view).pending.get(&key).copied() == Some(seq);
                if !current {
                    close_unclaimed_loaded(&guard_host, &result);
                    return;
                }
                access(view).pending.remove(&key);
                if !valid(view, target, cx) {
                    close_unclaimed_loaded(&guard_host, &result);
                    return;
                }
                let Some(current) = access(view).foreground.get(&target.tab).copied() else {
                    close_unclaimed_loaded(&guard_host, &result);
                    return;
                };
                let front = current == seq;
                let result = match result {
                    Ok(loaded) => {
                        let (id, created) =
                            access(view).install(host, loaded, window, cx, access, edited);
                        if front {
                            access(view).place_cursor(id, cursor, target, window, cx);
                        }
                        OpenResult::Opened { id, created, front }
                    }
                    Err(error) if front => OpenResult::Failed {
                        host: host.id(),
                        error,
                    },
                    Err(_) => return,
                };
                opened(view, target, result, window, cx);
            },
        );
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn restore<E: 'static>(
        &mut self,
        host: SharedHost,
        files: Vec<PathBuf>,
        target: OpenTarget,
        window: &Window,
        cx: &mut Context<E>,
        access: Access<E>,
        valid: ValidTarget<E>,
        landed: impl FnOnce(&mut E, Vec<Option<Loaded>>, &mut Window, &mut Context<E>) + 'static,
    ) {
        let epoch = self.context_epoch;
        let guard_host = host.clone();
        HostOps::run_in(
            host,
            window,
            cx,
            move |host| {
                files
                    .into_iter()
                    .map(|path| (path.clone(), load_file(host, path)))
                    .collect::<Vec<_>>()
            },
            move |view, loaded, window, cx| {
                if access(view).context_epoch != epoch || !valid(view, target, cx) {
                    close_unclaimed_batch(&guard_host, &loaded);
                    return;
                }
                let loaded = loaded
                    .into_iter()
                    .map(|(path, result)| match result {
                        Ok(file) => Some(file),
                        Err(error) => {
                            if !is_markdown_path(&path)
                                && !is_svg_path(&path)
                                && !is_json_path(&path)
                                && !is_yaml_path(&path)
                                && !is_toml_path(&path)
                                && !is_csv_path(&path)
                                && !super::is_xml_path(&path)
                            {
                                return None;
                            }
                            let message = match error {
                                EditorOpenError::Message(message) => message,
                                EditorOpenError::NotText(path) => t_fmt(
                                    L10nKey::EditorBinaryFile,
                                    &[("path", &path.display().to_string())],
                                ),
                            };
                            window.notify_app(message, cx);
                            None
                        }
                    })
                    .collect();
                landed(view, loaded, window, cx);
            },
        );
    }

    fn place_cursor<E: 'static>(
        &mut self,
        id: BufferId,
        cursor: Option<Position>,
        target: OpenTarget,
        window: &mut Window,
        cx: &mut Context<E>,
    ) {
        let Some(position) = cursor else { return };
        let Some(file) = self.get_mut(id) else { return };
        // A picture has no caret to put down: the request is about text.
        if !file.input.is_text() {
            return;
        }
        let input = if let (Some(source), Some(group)) = (file.input.markdown(), target.group) {
            EditorInput::Markdown(
                file.presentations
                    .markdown_view(source, target.tab, group, window, cx),
            )
        } else if let (Some(primary), Some(group)) = (file.input.svg(), target.group) {
            EditorInput::Svg(file.presentations.svg_view(primary, target.tab, group, cx))
        } else if let (Some(primary), Some(group)) = (file.input.json(), target.group) {
            EditorInput::Json(file.presentations.json_view(primary, target.tab, group, cx))
        } else if let (Some(primary), Some(group)) = (file.input.yaml(), target.group) {
            EditorInput::Yaml(file.presentations.yaml_view(primary, target.tab, group, cx))
        } else if let (Some(primary), Some(group)) = (file.input.toml(), target.group) {
            EditorInput::Toml(file.presentations.toml_view(primary, target.tab, group, cx))
        } else if let (Some(primary), Some(group)) = (file.input.csv(), target.group) {
            EditorInput::Csv(
                file.presentations
                    .csv_view(primary, target.tab, group, window, cx),
            )
        } else if let (Some(primary), Some(group)) = (file.input.xml(), target.group) {
            EditorInput::Xml(file.presentations.xml_view(primary, target.tab, group, cx))
        } else {
            file.input.clone()
        };
        place_cursor(input, position, CURSOR_SCROLL_ATTEMPTS, window, cx);
    }

    pub fn install<E: gpui_kit::EventEmitter<super::EditorPanelEvent> + 'static>(
        &mut self,
        host: SharedHost,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<E>,
        access: Access<E>,
        edited: Edited<E>,
    ) -> (BufferId, bool) {
        if let Some(id) = self.at(host.id(), loaded.path()) {
            if let Loaded::Sqlite(sqlite) = loaded
                && let Ok(opened) = sqlite.opened
            {
                host.sqlite_close(opened.view);
            }
            return (id, false);
        }
        match loaded {
            Loaded::Image(image) => (self.create_image(host, *image, window, cx), true),
            Loaded::Drawio(drawio) => (self.create_drawio(host, drawio, cx), true),
            Loaded::Sqlite(sqlite) => (self.create_sqlite(host, sqlite, window, cx), true),
            Loaded::Book(book) => (self.create_book(host, book, window, cx), true),
            Loaded::Pdf {
                path,
                mtime,
                content,
            } => (
                self.create_pdf(host, path, mtime, content, window, cx),
                true,
            ),
            Loaded::Text {
                path,
                text,
                format,
                mtime,
                version,
                config,
            } => {
                let by_path = language_for_path(&path);
                let language = if by_path != "text" {
                    by_path
                } else {
                    super::detect_language_from_shebang(&text).unwrap_or("text")
                };
                let indent = config.indent(lyrel_document::text::detect_indent(&text, language));
                let id = self.create(
                    host,
                    path,
                    None,
                    BufferKind::Text,
                    text,
                    format,
                    config,
                    indent,
                    mtime,
                    window,
                    cx,
                    access,
                    edited,
                );
                self.get_mut(id).unwrap().disk_version = Some(version);
                super::draft::connect(
                    self.get_mut(id).unwrap(),
                    window,
                    cx,
                    move |editor, id, draft, window, cx| {
                        let Some(file) = access(editor).get_mut(id) else {
                            return;
                        };
                        let changed = super::draft::apply(file, draft, window, cx);
                        if changed {
                            file.edit_seq = file.edit_seq.wrapping_add(1);
                            file.reload_seq = file.reload_seq.wrapping_add(1);
                            edited(editor, id, cx);
                        }
                        cx.notify();
                    },
                );
                (id, true)
            }
        }
    }

    /// A read-only image document: the decode already happened off the UI
    /// thread, so this only takes the texture lease and installs the state.
    fn create_image<E: 'static>(
        &mut self,
        host: SharedHost,
        image: LoadedImage,
        _window: &mut Window,
        cx: &mut Context<E>,
    ) -> BufferId {
        let LoadedImage {
            path,
            claimed,
            mtime,
            result,
        } = image;
        let wrap = cx
            .global::<lyrel_ui_base::config::Config>()
            .editor_soft_wrap;
        let id = BufferId::new();
        // A budget or format refusal is part of the document: it says so in
        // its own body and status line, and the next external change retries.
        let document = cx.new(|cx| ImageDocument::new(claimed, result, cx));
        let view = cx.new(|cx| ImageView::new(document, cx));
        let sub = cx.observe(&view, |_, _, cx| cx.notify());
        let observe = cx.observe(&view, |_, _, cx| cx.notify());
        self.files.push(OpenFile {
            id,
            path,
            untitled: None,
            host,
            input: EditorInput::Image(view),
            code_editor: None,
            presentations: Presentations::default(),
            markdown_resources: None,
            dirty: false,
            saved: Fingerprint::default(),
            format: None,
            saved_format: TextFormat::default(),
            saved_representation: None,
            config: EditorConfig::default(),
            indent: lyrel_document::text::detect_indent("", "text"),
            disk_mtime: mtime,
            disk_version: None,
            draft: None,
            parked: false,
            saving: false,
            saving_changes: false,
            edit_seq: 0,
            save_pending: false,
            save_as_pending: None,
            auto_save_seq: 0,
            reload_seq: 0,
            reload_request: 0,
            drawio_flush: None,
            drawio_flush_done: false,
            conflict: None,
            wrap,
            language_override: None,
            shebang_language: None,
            gutter: gutter::BufferGutter::default(),
            popups: None,
            pending_lsp_edits: Vec::new(),
            _sub: sub,
            _edits_sub: None,
            _observe: observe,
        });
        id
    }

    /// A read-only draw.io document. The page list and failure are already
    /// decided off the UI thread; the native surface starts only when the
    /// presentation paints with a real window handle.
    fn create_drawio<E: 'static>(
        &mut self,
        host: SharedHost,
        drawio: LoadedDrawio,
        cx: &mut Context<E>,
    ) -> BufferId {
        let LoadedDrawio {
            path,
            bytes,
            source,
            mtime,
        } = drawio;
        let wrap = cx
            .global::<lyrel_ui_base::config::Config>()
            .editor_soft_wrap;
        let id = BufferId::new();
        let saved = Fingerprint::of_bytes(&bytes);
        let version = source.is_ok().then(|| DocumentVersion::of_bytes(&bytes));
        let document = cx.new(|cx| DrawioDocument::new(bytes, source, cx));
        let view = cx.new(|cx| DrawioView::new(document, cx));
        let sub = cx.observe(&view, |_, _, cx| cx.notify());
        let observe = cx.observe(&view, |_, _, cx| cx.notify());
        self.files.push(OpenFile {
            id,
            path,
            untitled: None,
            host,
            input: EditorInput::Drawio(view),
            code_editor: None,
            presentations: Presentations::default(),
            markdown_resources: None,
            dirty: false,
            saved,
            format: None,
            saved_format: TextFormat::default(),
            saved_representation: None,
            config: EditorConfig::default(),
            indent: lyrel_document::text::detect_indent("", "text"),
            disk_mtime: mtime,
            disk_version: version,
            draft: None,
            parked: false,
            saving: false,
            saving_changes: false,
            edit_seq: 0,
            save_pending: false,
            save_as_pending: None,
            auto_save_seq: 0,
            reload_seq: 0,
            reload_request: 0,
            drawio_flush: None,
            drawio_flush_done: false,
            conflict: None,
            wrap,
            language_override: None,
            shebang_language: None,
            gutter: gutter::BufferGutter::default(),
            popups: None,
            pending_lsp_edits: Vec::new(),
            _sub: sub,
            _edits_sub: None,
            _observe: observe,
        });
        id
    }

    /// 数据库读取视图在所属 Host 建立，文档拥有并在关闭时释放它。
    fn create_sqlite<E: gpui_kit::EventEmitter<super::EditorPanelEvent> + 'static>(
        &mut self,
        host: SharedHost,
        sqlite: LoadedSqlite,
        window: &mut Window,
        cx: &mut Context<E>,
    ) -> BufferId {
        let LoadedSqlite {
            path,
            mtime,
            opened,
        } = sqlite;
        let id = BufferId::new();
        let document_host = host.clone();
        let document = cx.new(|cx| SqliteDocument::new(document_host, path.clone(), opened, cx));
        let view = cx.new(|cx| SqliteView::new(document.clone(), window, cx));
        document.update(cx, |document, cx| document.start(window, cx));
        let sub = cx.observe(&view, |_, _, cx| cx.notify());
        let observe = cx.observe(&view, |_, _, cx| cx.notify());
        let doc_sub = cx.subscribe(&document, |_, _, event, cx| match event {
            super::sqlite_document::SqliteDocumentEvent::UpdateRemoteServer(host_id) => {
                cx.emit(super::EditorPanelEvent::UpdateRemoteServer(*host_id));
            }
        });
        let wrap = cx
            .global::<lyrel_ui_base::config::Config>()
            .editor_soft_wrap;
        self.files.push(OpenFile {
            id,
            path,
            untitled: None,
            host,
            input: EditorInput::Sqlite(view),
            code_editor: None,
            presentations: Presentations::default(),
            markdown_resources: None,
            dirty: false,
            saved: Fingerprint::default(),
            format: None,
            saved_format: TextFormat::default(),
            saved_representation: None,
            config: EditorConfig::default(),
            indent: lyrel_document::text::detect_indent("", "text"),
            disk_mtime: mtime,
            draft: None,
            parked: false,
            disk_version: None,
            saving: false,
            saving_changes: false,
            edit_seq: 0,
            save_pending: false,
            save_as_pending: None,
            auto_save_seq: 0,
            reload_seq: 0,
            reload_request: 0,
            drawio_flush: None,
            drawio_flush_done: false,
            conflict: None,
            wrap,
            language_override: None,
            shebang_language: None,
            gutter: gutter::BufferGutter::default(),
            popups: None,
            pending_lsp_edits: Vec::new(),
            _sub: sub,
            _edits_sub: Some(doc_sub),
            _observe: observe,
        });
        id
    }

    /// A book document owns its coherent temporary copy, chapter cache,
    /// search index and reading record; the presentation is only a view.
    fn create_book<E: 'static>(
        &mut self,
        host: SharedHost,
        book: LoadedBook,
        window: &mut Window,
        cx: &mut Context<E>,
    ) -> BufferId {
        let path = book.path.clone();
        let mtime = book.mtime;
        let wrap = cx
            .global::<lyrel_ui_base::config::Config>()
            .editor_soft_wrap;
        let id = BufferId::new();
        let document = cx.new(|cx| BookDocument::new(book, cx));
        let view = cx.new(|cx| BookView::new(document, window, cx));
        let sub = cx.observe(&view, |_, _, cx| cx.notify());
        let observe = cx.observe(&view, |_, _, cx| cx.notify());
        self.files.push(OpenFile {
            id,
            path,
            untitled: None,
            host,
            input: EditorInput::Book(view),
            code_editor: None,
            presentations: Presentations::default(),
            markdown_resources: None,
            dirty: false,
            saved: Fingerprint::default(),
            format: None,
            saved_format: TextFormat::default(),
            saved_representation: None,
            config: EditorConfig::default(),
            indent: lyrel_document::text::detect_indent("", "text"),
            disk_mtime: mtime,
            disk_version: None,
            draft: None,
            parked: false,
            saving: false,
            saving_changes: false,
            edit_seq: 0,
            save_pending: false,
            save_as_pending: None,
            auto_save_seq: 0,
            reload_seq: 0,
            reload_request: 0,
            drawio_flush: None,
            drawio_flush_done: false,
            conflict: None,
            wrap,
            language_override: None,
            shebang_language: None,
            gutter: gutter::BufferGutter::default(),
            popups: None,
            pending_lsp_edits: Vec::new(),
            _sub: sub,
            _edits_sub: None,
            _observe: observe,
        });
        id
    }

    /// A read-only PDF document. Parsing and page rasterization happen off the
    /// UI thread; this only installs the document identity and its first view.
    fn create_pdf<E: 'static>(
        &mut self,
        host: SharedHost,
        path: PathBuf,
        mtime: Option<MTime>,
        content: PdfLoaded,
        window: &mut Window,
        cx: &mut Context<E>,
    ) -> BufferId {
        let wrap = cx
            .global::<lyrel_ui_base::config::Config>()
            .editor_soft_wrap;
        let id = BufferId::new();
        let document = cx.new(|_| PdfDocument::new(content));
        let view = cx.new(|cx| PdfView::new(document, window, cx));
        let sub = cx.observe(&view, |_, _, cx| cx.notify());
        let observe = cx.observe(&view, |_, _, cx| cx.notify());
        self.files.push(OpenFile {
            id,
            path,
            untitled: None,
            host,
            input: EditorInput::Pdf(view),
            code_editor: None,
            presentations: Presentations::default(),
            markdown_resources: None,
            dirty: false,
            saved: Fingerprint::default(),
            format: None,
            saved_format: TextFormat::default(),
            saved_representation: None,
            config: EditorConfig::default(),
            indent: lyrel_document::text::detect_indent("", "text"),
            disk_mtime: mtime,
            disk_version: None,
            draft: None,
            parked: false,
            saving: false,
            saving_changes: false,
            edit_seq: 0,
            save_pending: false,
            save_as_pending: None,
            auto_save_seq: 0,
            reload_seq: 0,
            reload_request: 0,
            drawio_flush: None,
            drawio_flush_done: false,
            conflict: None,
            wrap,
            language_override: None,
            shebang_language: None,
            gutter: gutter::BufferGutter::default(),
            popups: None,
            pending_lsp_edits: Vec::new(),
            _sub: sub,
            _edits_sub: None,
            _observe: observe,
        });
        id
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create<E: 'static>(
        &mut self,
        host: SharedHost,
        path: PathBuf,
        untitled: Option<u32>,
        kind: BufferKind,
        text: String,
        format: TextFormat,
        config: EditorConfig,
        indent: Indent,
        mtime: Option<MTime>,
        window: &mut Window,
        cx: &mut Context<E>,
        access: Access<E>,
        edited: Edited<E>,
    ) -> BufferId {
        let shebang_language = super::detect_language_from_shebang(&text);
        let language = if untitled.is_some() {
            shebang_language.unwrap_or("text")
        } else {
            let by_path = language_for_path(&path);
            if by_path != "text" {
                by_path
            } else {
                shebang_language.unwrap_or("text")
            }
        };
        let cfg = cx.global::<lyrel_ui_base::config::Config>();
        let wrap = cfg.editor_soft_wrap;
        let native_svg = untitled.is_none() && is_svg_path(&path);
        let native_json = untitled.is_none()
            && !native_svg
            && is_json_path(&path)
            && JsonFormat::from_path(&path).is_some();
        let native_yaml = untitled.is_none() && !native_svg && !native_json && is_yaml_path(&path);
        let native_toml = untitled.is_none() && !native_svg && !native_json && is_toml_path(&path);
        let native_csv = untitled.is_none() && is_csv_path(&path);
        let native_xml = untitled.is_none()
            && !native_svg
            && !native_json
            && !native_yaml
            && !native_toml
            && super::is_xml_path(&path);
        let native_markdown = if native_svg
            || native_json
            || native_yaml
            || native_toml
            || native_csv
            || native_xml
        {
            false
        } else if untitled.is_some() {
            matches!(kind, BufferKind::Markdown)
        } else {
            is_markdown_path(&path)
        };
        let id = BufferId::new();
        let (input, code_editor, popups, sub, observe) = if native_svg {
            let (lf_text, track) = super::source_buffer::LineEndingTrack::new(text, format);
            let editor = super::source_buffer::build_code_editor(
                language, indent, wrap, lf_text, window, cx,
            );
            let popups = cx.new(|cx| crate::lsp::popups::EditorPopups::new(&editor, window, cx));
            let sub = cx.subscribe_in(&editor, window, move |view, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                }
            });
            let preview = cx.new(|cx| SvgDocument::new(editor.clone(), popups.clone(), track, cx));
            let presentation = cx.new(|cx| SvgView::new(preview, SvgMode::Source, cx));
            let observe = cx.observe(&presentation, |_, _, cx| cx.notify());
            (
                EditorInput::Svg(presentation),
                Some(editor),
                Some(popups),
                sub,
                observe,
            )
        } else if native_json {
            let json_format =
                JsonFormat::from_path(&path).expect("native JSON path has a JSON-family format");
            let (lf_text, track) = super::source_buffer::LineEndingTrack::new(text, format);
            let editor = super::source_buffer::build_code_editor(
                language, indent, wrap, lf_text, window, cx,
            );
            let popups = cx.new(|cx| crate::lsp::popups::EditorPopups::new(&editor, window, cx));
            let sub = cx.subscribe_in(&editor, window, move |view, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                }
            });
            let json_document = cx.new(|cx| {
                JsonDocument::new(
                    editor.clone(),
                    popups.clone(),
                    track,
                    JsonShell::new(json_format),
                    cx,
                )
            });
            let presentation = cx.new(|cx| JsonView::new(json_document, JsonMode::Structure, cx));
            let observe = cx.observe(&presentation, |_, _, cx| cx.notify());
            (
                EditorInput::Json(presentation),
                Some(editor),
                Some(popups),
                sub,
                observe,
            )
        } else if native_yaml {
            let (lf_text, track) = super::source_buffer::LineEndingTrack::new(text, format);
            let editor = super::source_buffer::build_code_editor(
                language, indent, wrap, lf_text, window, cx,
            );
            let popups = cx.new(|cx| crate::lsp::popups::EditorPopups::new(&editor, window, cx));
            let sub = cx.subscribe_in(&editor, window, move |view, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                }
            });
            let yaml_document = cx
                .new(|cx| YamlDocument::new(editor.clone(), popups.clone(), track, YamlShell, cx));
            let presentation = cx.new(|cx| YamlView::new(yaml_document, YamlMode::Structure, cx));
            let observe = cx.observe(&presentation, |_, _, cx| cx.notify());
            (
                EditorInput::Yaml(presentation),
                Some(editor),
                Some(popups),
                sub,
                observe,
            )
        } else if native_toml {
            let (lf_text, track) = super::source_buffer::LineEndingTrack::new(text, format);
            let editor = super::source_buffer::build_code_editor(
                language, indent, wrap, lf_text, window, cx,
            );
            let popups = cx.new(|cx| crate::lsp::popups::EditorPopups::new(&editor, window, cx));
            let sub = cx.subscribe_in(&editor, window, move |view, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                }
            });
            let toml_document = cx
                .new(|cx| TomlDocument::new(editor.clone(), popups.clone(), track, TomlShell, cx));
            let presentation = cx.new(|cx| TomlView::new(toml_document, TomlMode::Structure, cx));
            let observe = cx.observe(&presentation, |_, _, cx| cx.notify());
            (
                EditorInput::Toml(presentation),
                Some(editor),
                Some(popups),
                sub,
                observe,
            )
        } else if native_csv {
            let delimiter = csv_delimiter(&path);
            let (lf_text, track) = super::source_buffer::LineEndingTrack::new(text, format);
            let editor = super::source_buffer::build_code_editor(
                language, indent, wrap, lf_text, window, cx,
            );
            let popups = cx.new(|cx| crate::lsp::popups::EditorPopups::new(&editor, window, cx));
            let sub = cx.subscribe_in(&editor, window, move |view, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                }
            });
            let table =
                cx.new(|cx| CsvDocument::new(editor.clone(), popups.clone(), track, delimiter, cx));
            let presentation = cx.new(|cx| CsvView::new(table, CsvMode::Table, window, cx));
            let observe = cx.observe(&presentation, |_, _, cx| cx.notify());
            (
                EditorInput::Csv(presentation),
                Some(editor),
                Some(popups),
                sub,
                observe,
            )
        } else if native_xml {
            let (lf_text, track) = super::source_buffer::LineEndingTrack::new(text, format);
            let editor = super::source_buffer::build_code_editor(
                language, indent, wrap, lf_text, window, cx,
            );
            let popups = cx.new(|cx| crate::lsp::popups::EditorPopups::new(&editor, window, cx));
            let sub = cx.subscribe_in(&editor, window, move |view, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                }
            });
            let xml_document =
                cx.new(|cx| XmlDocument::new(editor.clone(), popups.clone(), track, XmlShell, cx));
            let presentation = cx.new(|cx| XmlView::new(xml_document, XmlMode::Structure, cx));
            let observe = cx.observe(&presentation, |_, _, cx| cx.notify());
            (
                EditorInput::Xml(presentation),
                Some(editor),
                Some(popups),
                sub,
                observe,
            )
        } else if native_markdown {
            let document = cx.new(|_| lyrel_markdown_editor::Document::new(text, format));
            let sub = cx.subscribe_in(
                &document,
                window,
                move |view, _, _: &lyrel_markdown_editor::DocumentEvent, _, cx| {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                },
            );
            let presentation = cx.new(|cx| {
                let mut view = lyrel_markdown_editor::EditorState::for_document(document, cx);
                markdown::configure(&mut view, cx);
                view.set_soft_wrap(wrap, cx);
                view.set_tab_indent(indent.size);
                if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("mdx"))
                {
                    view.set_source_only(true, cx);
                }
                view
            });
            super::markdown_formula::install(&presentation, window, cx);
            let observe = cx.observe(&presentation, |_, _, cx| cx.notify());
            (
                EditorInput::Markdown(presentation),
                None,
                None,
                sub,
                observe,
            )
        } else {
            let input =
                super::source_buffer::build_code_editor(language, indent, wrap, text, window, cx);
            let popups = cx.new(|cx| crate::lsp::popups::EditorPopups::new(&input, window, cx));
            let sub = cx.subscribe_in(&input, window, move |view, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    access(view).note_edit(id, cx);
                    edited(view, id, cx);
                }
            });
            let observe = cx.observe(&input, |_, _, cx| cx.notify());
            (
                EditorInput::Code(input.clone()),
                Some(input),
                Some(popups),
                sub,
                observe,
            )
        };
        let edits_sub = code_editor.as_ref().map(|code_input| {
            cx.subscribe_in(
                code_input,
                window,
                move |view, _, ev: &gpui_kit::component::input::InputEditsEvent, _, _cx| {
                    access(view).record_input_edits(id, ev.edits());
                },
            )
        });
        // `create` only builds text inputs; a picture goes through
        // `create_image`, so the text capability is always here.
        let saved = {
            let text = input.text().expect("text input");
            let value = text.read(cx);
            Fingerprint::of_chunks(value.text().len(), value.text().chunks())
        };
        let saved_representation = input
            .source_document(cx)
            .map(|document| document.read(cx).representation_fingerprint())
            .or_else(|| input.structured_representation_fingerprint(cx));
        self.files.push(OpenFile {
            id,
            path,
            untitled,
            host,
            input,
            code_editor,
            presentations: Presentations::default(),
            markdown_resources: None,
            dirty: false,
            saved,
            format: (!native_markdown
                && !native_svg
                && !native_json
                && !native_yaml
                && !native_toml
                && !native_csv
                && !native_xml)
                .then_some(format),
            saved_format: format,
            saved_representation,
            config,
            indent,
            disk_mtime: mtime,
            disk_version: None,
            draft: None,
            parked: false,
            saving: false,
            saving_changes: false,
            edit_seq: 0,
            save_pending: false,
            save_as_pending: None,
            auto_save_seq: 0,
            reload_seq: 0,
            reload_request: 0,
            drawio_flush: None,
            drawio_flush_done: false,
            conflict: None,
            wrap,
            language_override: None,
            shebang_language,
            gutter: gutter::BufferGutter::default(),
            popups,
            pending_lsp_edits: Vec::new(),
            _sub: sub,
            _edits_sub: edits_sub,
            _observe: observe,
        });
        id
    }

    /// A watch only sees buffers on its own Host. SFTP-only buffers retain
    /// save-time conflict detection rather than borrowing a local watcher.
    pub fn rebuild_watch(&mut self, host: Option<SharedHost>, cx: &mut Context<EditorPanelState>) {
        let changed_host = match (&self.watch_host, &host) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed_host {
            self.watch_generation = self.watch_generation.wrapping_add(1);
            self.watch = None;
            self.watch_host = host.clone();
            self.watch_opening = false;
            self.watch_busy = false;
            self.watch_dirty = false;
        }
        let files: HashSet<PathBuf> = self
            .files
            .iter()
            .filter(|file| {
                file.untitled.is_none() && Some(file.host.id()) == host.as_ref().map(|h| h.id())
            })
            .map(|file| file.path.clone())
            .collect();
        let sep = host
            .as_ref()
            .map(|h| h.separator())
            .unwrap_or(std::path::MAIN_SEPARATOR);
        let dirs = files
            .iter()
            .filter_map(|path| lyrel_core::host::path::parent(path, sep))
            .collect();
        self.watched_files = files;
        if dirs == self.watched_dirs && !changed_host {
            return;
        }
        self.watched_dirs = dirs;
        self.apply_watch(cx);
    }

    fn apply_watch(&mut self, cx: &mut Context<EditorPanelState>) {
        let Some(host) = self.watch_host.clone() else {
            return;
        };
        let generation = self.watch_generation;
        let want: Vec<PathBuf> = self.watched_dirs.iter().cloned().collect();
        if let Some(sub) = self.watch.clone() {
            if self.watch_busy {
                self.watch_dirty = true;
                return;
            }
            self.watch_busy = true;
            HostOps::run(
                host,
                cx,
                move |_| sub.set_dirs(&want),
                move |view, result, cx| {
                    let owner = &mut view.buffers;
                    if owner.watch_generation != generation {
                        return;
                    }
                    owner.watch_busy = false;
                    if let Err(error) = result {
                        log::warn!("editor: could not update the watched set: {error}");
                    }
                    if std::mem::take(&mut owner.watch_dirty) {
                        owner.apply_watch(cx);
                    }
                },
            );
            return;
        }
        if self.watch_opening {
            return;
        }
        self.watch_opening = true;
        let opened_with = self.watched_dirs.clone();
        HostOps::run(
            host,
            cx,
            move |h| h.watch(&want).map(Arc::new),
            move |view, result: std::io::Result<Arc<WatchSub>>, cx| {
                let owner = &mut view.buffers;
                if owner.watch_generation != generation {
                    return;
                }
                owner.watch_opening = false;
                let sub = match result {
                    Ok(sub) => sub,
                    Err(error) => {
                        log::warn!("editor: external-change watcher unavailable: {error}");
                        return;
                    }
                };
                let events = sub.events().clone();
                let tx = owner.events_tx.clone();
                owner.watch = Some(sub);
                if owner.watched_dirs != opened_with {
                    owner.apply_watch(cx);
                }
                cx.spawn(async move |_, _| {
                    while let Ok(paths) = events.recv().await {
                        if tx.send(WatchBatch { generation, paths }).await.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            },
        );
    }

    pub fn external_change(
        &mut self,
        path: &Path,
        window: &Window,
        cx: &mut Context<EditorPanelState>,
    ) {
        let Some(host) = self.watch_host.clone() else {
            return;
        };
        let Some(id) = self.at(host.id(), path) else {
            return;
        };
        let Some(file) = self.get(id).filter(|file| !file.saving) else {
            return;
        };
        let seq = file.reload_seq;
        let baseline = file.disk_mtime;
        let dirty = file.dirty
            || file
                .input
                .source_document(cx)
                .is_some_and(|doc| doc.read(cx).has_composition());
        let read_limit = if !dirty || !file.input.is_savable() {
            0
        } else if file.input.drawio().is_some() {
            drawio::MAX_DOCUMENT_BYTES as u64
        } else {
            MAX_FILE_BYTES
        };
        let generation = self.watch_generation;
        let target = path.to_path_buf();
        let expected = target.clone();
        HostOps::run_in(
            host.clone(),
            window,
            cx,
            move |h| {
                let observed = match h.stat(&target) {
                    Ok(meta) => Observed::Present(meta.mtime),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Observed::Missing,
                    Err(_) => Observed::Present(None),
                };
                let version = match observed {
                    Observed::Present(mtime)
                        if read_limit != 0 && (mtime.is_none() || mtime != baseline) =>
                    {
                        read_file_segmented(h, &target, read_limit, &CancelToken::default(), |_| {})
                            .ok()
                            .filter(|read| read.meta.mtime == mtime)
                            .map(|read| DocumentVersion::of_bytes(&read.bytes))
                    }
                    _ => None,
                };
                (observed, version)
            },
            move |view, (observed, version), window, cx| {
                let owner = &mut view.buffers;
                if owner.watch_generation != generation {
                    return;
                }
                if owner
                    .get(id)
                    .is_none_or(|file| file.reload_seq != seq || !file.is_at(host.id(), &expected))
                {
                    return;
                }
                if owner.apply_external_change(id, observed, version, cx) {
                    owner.reload(
                        id,
                        window,
                        cx,
                        |editor| &mut editor.buffers,
                        EditorPanelState::buffer_edited,
                    );
                }
            },
        );
    }

    /// Returns whether the clean buffer needs reloading; conflicts never
    /// replace text and therefore preserve every tab's unsaved edits.
    fn apply_external_change<E: 'static>(
        &mut self,
        id: BufferId,
        observed: Observed,
        version: Option<DocumentVersion>,
        cx: &mut Context<E>,
    ) -> bool {
        let Some(file) = self.get_mut(id) else {
            return false;
        };
        let pending = file
            .input
            .source_document(cx)
            .is_some_and(|document| document.read(cx).has_composition());
        match classify_external_change(
            file.saving,
            file.dirty || pending,
            file.disk_mtime,
            observed,
        ) {
            ExternalChange::Ignore => {}
            ExternalChange::Conflict => {
                if let Observed::Present(mtime) = observed {
                    file.conflict = Some(DiskConflict::Changed(mtime, version));
                }
                super::draft::publish_disk(file, cx);
                cx.notify();
            }
            ExternalChange::Deleted => {
                file.conflict = Some(DiskConflict::Deleted);
                file.disk_mtime = None;
                super::draft::publish_disk(file, cx);
                cx.notify();
            }
            ExternalChange::Reload => return true,
        }
        false
    }

    pub fn reload<E: 'static>(
        &mut self,
        id: BufferId,
        window: &Window,
        cx: &mut Context<E>,
        access: Access<E>,
        edited: Edited<E>,
    ) {
        let Some(file) = self.get_mut(id).filter(|file| file.untitled.is_none()) else {
            return;
        };
        let target = file.path.clone();
        let expected = target.clone();
        let host = file.host.clone();
        let host_id = host.id();
        // Markdown, SVG, CSV and structured documents decode through the strict
        // source codec so mixed terminators and declared encodings survive a reload.
        let source = file.input.source_document(cx);
        let source_reload = source.is_some() || file.input.is_structured();
        let image = file.input.image().cloned();
        let drawio = file.input.drawio().cloned();
        let drawio_reload = drawio.is_some();
        if let Some(view) = &drawio {
            let document = view.read(cx).document().clone();
            document.update(cx, |document, cx| document.begin_reload(cx));
        }
        let sqlite = file.input.sqlite().cloned();
        let book = file
            .input
            .book()
            .map(|view| view.read(cx).document().clone());
        let pdf = file.input.pdf().cloned();
        let input_lease = file.input.source_edit_revision(cx);
        let pending_lease = source
            .as_ref()
            .map(|document| document.read(cx).has_composition());
        // The document's own claim survives a rename or a probe-only open;
        // reload must not fall back to the extension and lose the format.
        let image_claimed = image
            .as_ref()
            .and_then(|view| view.read(cx).document().read(cx).claimed());
        file.reload_seq = file.reload_seq.wrapping_add(1);
        let edit_seq = file.reload_seq;
        file.reload_request = file.reload_request.wrapping_add(1);
        let seq = file.reload_request;
        // The status line says a fresh read is under way; the old picture
        // stays until the new one (or its refusal) replaces it.
        if let Some(view) = &image {
            let document = view.read(cx).document().clone();
            document.update(cx, |document, cx| document.begin_reload(cx));
        }
        if let Some(view) = &pdf {
            let document = view.read(cx).document().clone();
            document.update(cx, |document, cx| document.begin_reload(cx));
        }
        let image_reload = image.is_some();
        let sqlite_reload = sqlite.is_some();
        let guard_host = host.clone();
        let pdf_reload = pdf.is_some();
        HostOps::run_in(
            host,
            window,
            cx,
            move |h| {
                if drawio_reload {
                    let meta = h.stat(&target)?;
                    if meta.len > drawio::MAX_DOCUMENT_BYTES as u64 {
                        return Ok(Reloaded::Drawio(LoadedDrawio {
                            path: target,
                            bytes: Arc::from([]),
                            source: Err(drawio::DrawioError::TooLarge),
                            mtime: meta.mtime,
                        }));
                    }
                    let bytes = h.read_file(&target, drawio::MAX_DOCUMENT_BYTES as u64)?;
                    let source = drawio::parse(&bytes);
                    return Ok(Reloaded::Drawio(LoadedDrawio {
                        path: target,
                        bytes: Arc::from(bytes),
                        source,
                        mtime: meta.mtime,
                    }));
                }
                if sqlite_reload {
                    let meta = h.stat(&target)?;
                    return Ok(Reloaded::Sqlite(load_sqlite(h, target, meta)));
                }
                if book.is_some() {
                    let meta = h.stat(&target)?;
                    return book_document::load_claimed(h, target, meta).map(Reloaded::Book);
                }
                if image_reload {
                    let format = image_claimed
                        .or_else(|| ImageFormat::from_extension(&target))
                        .ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                t(L10nKey::MarkdownImageUnsupported),
                            )
                        })?;
                    let meta = h.stat(&target)?;
                    return read_image(h, target, format, meta)
                        .map(|image| Reloaded::Image(Box::new(image)));
                }
                if pdf_reload {
                    let meta = h.stat(&target)?;
                    return read_pdf(h, target, meta)
                        .map(|(content, mtime)| Reloaded::Pdf(content, mtime));
                }
                let read = read_file_segmented(
                    h,
                    &target,
                    MAX_FILE_BYTES,
                    &CancelToken::default(),
                    |_| {},
                )?;
                let mtime = read.meta.mtime.ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "the opened file version has no modification time",
                    )
                })?;
                let bytes = read.bytes;
                let decoded = if source_reload {
                    lyrel_document::text::decode_source(&bytes)?
                } else {
                    lyrel_document::text::decode(&bytes)
                }
                .ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "no longer text")
                })?;
                Ok(Reloaded::Text(
                    decoded,
                    mtime,
                    DocumentVersion::of_bytes(&bytes),
                ))
            },
            move |view, result: std::io::Result<Reloaded>, window, cx| {
                let Some(file) = access(view).get_mut(id) else {
                    close_unclaimed_sqlite(&guard_host, &result);
                    return;
                };
                if file.reload_request != seq || !file.is_at(host_id, &expected) {
                    close_unclaimed_sqlite(&guard_host, &result);
                    return;
                }
                let reloaded = match result {
                    Ok(reloaded) => reloaded,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        file.conflict = Some(DiskConflict::Deleted);
                        file.disk_mtime = None;
                        cx.notify();
                        return;
                    }
                    Err(error) => {
                        log::warn!("editor: reload of {} failed: {error}", file.path.display());
                        let context =
                            t_fmt(L10nKey::EditorReloadFailed, &[("name", &file.label())]);
                        let reason = match error.kind() {
                            std::io::ErrorKind::Unsupported if file.input.is_text() => {
                                Some(L10nKey::EditorReloadVersionUnavailable)
                            }
                            _ if is_file_changed(&error) => {
                                Some(L10nKey::EditorReloadVersionChanged)
                            }
                            _ => None,
                        };
                        if let Some(reason) = reason {
                            let localized = std::io::Error::new(error.kind(), t(reason));
                            HostOps::notify_err(window, cx, &context, &localized);
                        } else {
                            HostOps::notify_err(window, cx, &context, &error);
                        }
                        return;
                    }
                };
                let (decoded, mtime, version) = match reloaded {
                    Reloaded::Text(decoded, mtime, version) => (decoded, mtime, version),
                    // A diagram is read-only in this ticket, so the freshest
                    // bytes are the document. The old engine session is retired
                    // by the document revision change.
                    Reloaded::Drawio(drawio) => {
                        file.disk_mtime = drawio.mtime;
                        if file.dirty {
                            // The freshest bytes stay on disk while the engine
                            // edits live in the document; "Keep mine" now has
                            // a real side to keep.
                            file.conflict = Some(DiskConflict::Changed(
                                drawio.mtime,
                                Some(DocumentVersion::of_bytes(&drawio.bytes)),
                            ));
                            cx.notify();
                            return;
                        }
                        file.conflict = None;
                        if let Some(view) = file.input.drawio().cloned() {
                            let LoadedDrawio { bytes, source, .. } = drawio;
                            file.saved = Fingerprint::of_bytes(&bytes);
                            file.disk_version =
                                source.is_ok().then(|| DocumentVersion::of_bytes(&bytes));
                            let document = view.read(cx).document().clone();
                            document.update(cx, |document, cx| document.replace(bytes, source, cx));
                        }
                        cx.notify();
                        return;
                    }
                    // A book cannot be edited, so nothing here can conflict:
                    // the freshest coherent copy is the document. Typography is
                    // kept; a changed fingerprint resets position/bookmarks.
                    Reloaded::Book(book) => {
                        file.disk_mtime = book.mtime;
                        file.conflict = None;
                        let document = file
                            .input
                            .book()
                            .map(|view| view.read(cx).document().clone());
                        if let Some(document) = document {
                            document.update(cx, |document, cx| document.replace(book, cx));
                        }
                        cx.notify();
                        return;
                    }
                    // PDFs are read-only too: a clean document takes the new
                    // bytes, including a new password or format failure.
                    Reloaded::Pdf(content, mtime) => {
                        file.disk_mtime = mtime;
                        file.conflict = None;
                        let document = file
                            .input
                            .pdf()
                            .map(|view| view.read(cx).document().clone());
                        if let Some(document) = document {
                            document.update(cx, |document, cx| document.replace(content, cx));
                        }
                        cx.notify();
                        return;
                    }
                    // A picture cannot be edited, so nothing here can conflict:
                    // the freshest bytes are the document.
                    Reloaded::Image(image) => {
                        file.disk_mtime = image.mtime;
                        file.conflict = None;
                        let document = file
                            .input
                            .image()
                            .map(|view| view.read(cx).document().clone());
                        if let Some(document) = document {
                            document.update(cx, |document, cx| document.replace(image.result, cx));
                        }
                        cx.notify();
                        return;
                    }
                    // A database is read-only here too: the freshest view
                    // replaces the old one, and late pages of the old view
                    // are rejected by its identity.
                    Reloaded::Sqlite(sqlite) => {
                        file.disk_mtime = sqlite.mtime;
                        file.conflict = None;
                        let document = file
                            .input
                            .sqlite()
                            .map(|view| view.read(cx).document().clone());
                        if let Some(document) = document {
                            document.update(cx, |document, cx| {
                                document.replace(sqlite.opened, window, cx)
                            });
                        }
                        cx.notify();
                        return;
                    }
                };
                if file.reload_seq != edit_seq
                    || input_lease
                        .is_some_and(|lease| file.input.source_edit_revision(cx) != Some(lease))
                {
                    file.conflict = Some(DiskConflict::Changed(Some(mtime), Some(version)));
                    super::draft::publish_disk(file, cx);
                    cx.notify();
                    return;
                }
                if pending_lease.is_some_and(|pending| {
                    pending
                        || source
                            .as_ref()
                            .is_none_or(|document| document.read(cx).has_composition())
                }) {
                    file.conflict = Some(DiskConflict::Changed(Some(mtime), Some(version)));
                    super::draft::publish_disk(file, cx);
                    cx.notify();
                    return;
                }
                // This is the timestamp of the bytes we are installing. A new
                // stat could observe a replacement that this read never saw.
                file.disk_mtime = Some(mtime);
                file.disk_version = Some(version);
                file.conflict = None;
                file.saved_format = decoded.format;
                let input = file.input.clone();
                if let Some(document) = &source {
                    document.update(cx, |document, cx| {
                        document.reload(decoded.text, decoded.format, cx)
                    });
                } else if input.reload_structured(decoded.text.clone(), decoded.format, window, cx)
                {
                } else {
                    file.set_format(decoded.format, cx);
                    replace_buffer_text(&input, &decoded.text, window, cx);
                }
                let file = access(view).get_mut(id).unwrap();
                // This arm only runs for reloaded text; pictures reload their
                // own image state and never reach it.
                if let Some(text) = file.input.text() {
                    let value = text.read(cx);
                    file.saved = Fingerprint::of_chunks(value.text().len(), value.text().chunks());
                }
                file.saved_representation = file.representation_fingerprint(cx);
                super::draft::publish_disk(file, cx);
                access(view).note_edit(id, cx);
                edited(view, id, cx);
            },
        );
    }

    pub fn path_moved(
        &mut self,
        host: HostId,
        from: &Path,
        to: &Path,
        cx: &mut gpui_kit::App,
    ) -> bool {
        let mut moved = false;
        for file in &mut self.files {
            if file.untitled.is_some() || file.host.id() != host {
                continue;
            }
            let Ok(rest) = file.path.strip_prefix(from) else {
                continue;
            };
            file.path = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
            file.auto_save_seq = file.auto_save_seq.wrapping_add(1);
            file.reload_seq = file.reload_seq.wrapping_add(1);
            file.reload_request = file.reload_request.wrapping_add(1);
            file.input.set_highlighter(file.language().to_owned(), cx);
            let source_only = file
                .path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("mdx"));
            file.presentations
                .set_source_only(source_only, &file.input, cx);
            moved = true;
        }
        moved
    }

    pub fn path_removed(&mut self, host: HostId, path: &Path) {
        for file in &mut self.files {
            if file.untitled.is_none() && file.host.id() == host && file.path.starts_with(path) {
                file.conflict = Some(DiskConflict::Deleted);
                file.disk_mtime = None;
                file.reload_seq = file.reload_seq.wrapping_add(1);
                file.reload_request = file.reload_request.wrapping_add(1);
            }
        }
    }
}
/// A file read off its Host, decoded and ready to become a buffer.
pub enum Loaded {
    Text {
        path: PathBuf,
        text: String,
        format: TextFormat,
        mtime: Option<MTime>,
        version: DocumentVersion,
        config: EditorConfig,
    },
    /// An image: the bytes arrived, but whether they decode is part of the
    /// document, not of the read — a corrupt picture still gets a place.
    Image(Box<LoadedImage>),
    /// A draw.io file. Parsing its page list happened on the Host thread;
    /// failure is part of the document, not a reason to fall back to text.
    Drawio(LoadedDrawio),
    /// 读取视图由所属 Host 建立；失败也保留独立文档和可见错误。
    Sqlite(LoadedSqlite),
    /// A coherent book copy and its package answer. A corrupt or protected
    /// EPUB is still a document with a place and a visible reason.
    Book(LoadedBook),
    /// A PDF: parse/password failures are the document's own visible state, so
    /// the file still gets a tab with an explanation and a retry path.
    Pdf {
        path: PathBuf,
        mtime: Option<MTime>,
        content: PdfLoaded,
    },
}

pub struct LoadedDrawio {
    path: PathBuf,
    bytes: Arc<[u8]>,
    source: Result<drawio::DrawioSource, drawio::DrawioError>,
    mtime: Option<MTime>,
}

pub struct LoadedSqlite {
    path: PathBuf,
    mtime: Option<MTime>,
    opened: std::io::Result<SqliteOpened>,
}

pub struct LoadedImage {
    path: PathBuf,
    /// What the name or magic claimed; the failure label when the bytes do
    /// not decode.
    claimed: Option<ImageFormat>,
    mtime: Option<MTime>,
    result: ImageOutcome,
}

impl Loaded {
    fn path(&self) -> &Path {
        match self {
            Self::Text { path, .. } => path,
            Self::Image(image) => &image.path,
            Self::Drawio(drawio) => &drawio.path,
            Self::Sqlite(sqlite) => &sqlite.path,
            Self::Book(book) => &book.path,
            Self::Pdf { path, .. } => path,
        }
    }
}

/// 一次重新读取在 Host 线程上得到的东西。
enum Reloaded {
    Text(lyrel_document::text::Decoded, MTime, DocumentVersion),
    Image(Box<LoadedImage>),
    Drawio(LoadedDrawio),
    Sqlite(LoadedSqlite),
    Book(LoadedBook),
    Pdf(PdfLoaded, Option<MTime>),
}

/// Reads, sizes, decodes and configures a file, on the host's own thread.
fn load_file(
    h: &dyn lyrel_core::host::Host,
    requested: PathBuf,
) -> Result<Loaded, EditorOpenError> {
    let path = h.canonicalize(&requested).unwrap_or(requested);
    let claimed = ImageFormat::from_extension(&path);
    let claimed_pdf = is_pdf_path(&path);
    let meta = h.stat(&path).map_err(|e| {
        EditorOpenError::Message(t_fmt(
            L10nKey::EditorCantOpen,
            &[("path", &path.display().to_string()), ("e", &e.to_string())],
        ))
    })?;
    // A file that names itself an EPUB, or an archive whose container names
    // one, is a book before it is a picture or a text decode. A generic ZIP
    // that carries no EPUB container keeps the workbench's existing handling.
    if let Some(loaded) = load_book_candidate(h, &path, meta)? {
        return Ok(loaded);
    }
    if claimed_pdf {
        return load_pdf(h, path, meta);
    }
    if is_drawio_path(&path) {
        return load_drawio(h, path, meta);
    }
    if let Some(format) = claimed {
        return load_image(h, path, format, meta);
    }
    // 数据库不能被当作文本读进内存：整库下载已经被数据库浏览本身排除。
    // 名称是唯一不读文件内容的判据；真正的识别与错误由只读打开给出。
    if is_sqlite_path(&path) {
        return Ok(Loaded::Sqlite(load_sqlite(h, path, meta)));
    }
    if meta.len > MAX_FILE_BYTES {
        return Err(EditorOpenError::Message(t_fmt(
            L10nKey::EditorFileTooLarge,
            &[
                ("path", &path.display().to_string()),
                ("size", &(meta.len / (1024 * 1024)).to_string()),
            ],
        )));
    }
    let bytes = h.read_file(&path, MAX_FILE_BYTES).map_err(|e| {
        EditorOpenError::Message(t_fmt(
            L10nKey::EditorCantRead,
            &[("path", &path.display().to_string()), ("e", &e.to_string())],
        ))
    })?;
    // A draw.io document saved with a generic name still has its own root.
    // This is a bounded probe, and it wins over the text and image fallbacks:
    // rendering it as source would hide the diagram the file declares.
    if drawio::looks_like_drawio(&bytes) {
        return Ok(loaded_drawio(path, meta.mtime, bytes));
    }
    // A name that claims nothing can still hold a picture. Only magic the
    // formats actually start with counts here, and only after text decoding
    // has had its chance: a file the editor can show as text keeps that.
    if let Some(format) = ImageFormat::probe(&bytes) {
        return load_image(h, path, format, meta);
    }
    if is_pdf_bytes(&bytes) {
        return Ok(Loaded::Pdf {
            path,
            mtime: meta.mtime,
            content: pdf_content(bytes),
        });
    }
    let Some(decoded) = decode_file(&path, &bytes).map_err(|error| {
        EditorOpenError::Message(t_fmt(
            L10nKey::EditorCantRead,
            &[
                ("path", &path.display().to_string()),
                ("e", &error.to_string()),
            ],
        ))
    })?
    else {
        // A ZIP renamed away from `.epub` is still identified by its container,
        // not by its extension. A plain archive has no container and keeps the
        // existing external-open behaviour.
        if (bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06"))
            && let Ok(BookOpen::Book(book)) = book_document::load(h, path.clone(), meta)
        {
            return Ok(Loaded::Book(*book));
        }
        return Err(EditorOpenError::NotText(path));
    };
    let config = read_editorconfig(h, &path);
    Ok(Loaded::Text {
        path,
        text: decoded.text,
        format: decoded.format,
        mtime: meta.mtime,
        version: DocumentVersion::of_bytes(&bytes),
        config,
    })
}

/// A reloaded read view that never reached a live document is closed here,
/// not left for the Host's idle reaper: a tab that closed mid-read should not
/// keep a transaction open.
fn close_unclaimed_sqlite(host: &SharedHost, result: &std::io::Result<Reloaded>) {
    if let Ok(Reloaded::Sqlite(sqlite)) = result
        && let Ok(opened) = &sqlite.opened
    {
        host.sqlite_close(opened.view);
    }
}

/// The same release for a first open whose target was closed or replaced
/// before it landed.
fn close_unclaimed_loaded(host: &SharedHost, result: &Result<Loaded, EditorOpenError>) {
    if let Ok(Loaded::Sqlite(sqlite)) = result
        && let Ok(opened) = &sqlite.opened
    {
        host.sqlite_close(opened.view);
    }
}

/// And for a restore batch that reached no live tab.
fn close_unclaimed_batch(host: &SharedHost, loaded: &[(PathBuf, Result<Loaded, EditorOpenError>)]) {
    for (_, result) in loaded {
        close_unclaimed_loaded(host, result);
    }
}

/// Opens a read-only view on the owning Host, still on its thread. The view
/// is not read or copied here: only the bounded metadata and page requests
/// that follow cross the transport. An open failure is carried into the
/// document so the reader can see the reason and retry.
fn load_sqlite(
    h: &dyn lyrel_core::host::Host,
    path: PathBuf,
    meta: lyrel_core::host::Meta,
) -> LoadedSqlite {
    let cancel = SqliteCancel::new();
    let opened = h.sqlite_open(&path, &cancel);
    LoadedSqlite {
        path,
        mtime: meta.mtime,
        opened,
    }
}

/// Recognises a book before generic text and ZIP handling.
///
/// `.epub` is a claim even when the container is broken; a `.zip` becomes a
/// book only when its package really opens, so ordinary archives retain their
/// external-open behaviour.
fn load_book_candidate(
    h: &dyn lyrel_core::host::Host,
    path: &Path,
    meta: lyrel_core::host::Meta,
) -> Result<Option<Loaded>, EditorOpenError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let claimed = extension.as_deref() == Some("epub");
    if !claimed && extension.as_deref() != Some("zip") {
        return Ok(None);
    }
    if claimed {
        return book_document::load_claimed(h, path.to_path_buf(), meta)
            .map(|book| Some(Loaded::Book(book)))
            .map_err(|error| book_read_error(path, error));
    }
    match book_document::load(h, path.to_path_buf(), meta) {
        Ok(BookOpen::Book(book)) if book.is_ready() => Ok(Some(Loaded::Book(*book))),
        Ok(BookOpen::Book(_)) | Ok(BookOpen::NotEpub(_)) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => Ok(None),
        Err(error) => Err(book_read_error(path, error)),
    }
}

fn book_read_error(path: &Path, error: std::io::Error) -> EditorOpenError {
    let key = match error.kind() {
        std::io::ErrorKind::FileTooLarge => L10nKey::EditorFileTooLarge,
        _ => L10nKey::EditorCantRead,
    };
    EditorOpenError::Message(t_fmt(
        key,
        &[
            ("path", &path.display().to_string()),
            ("e", &error.to_string()),
            ("size", &error.to_string()),
        ],
    ))
}

/// Reads a `.drawio`/`.dio` file under the diagram budget. An oversized or
/// malformed file still becomes a visible document, not a silent text fallback.
fn load_drawio(
    h: &dyn lyrel_core::host::Host,
    path: PathBuf,
    meta: lyrel_core::host::Meta,
) -> Result<Loaded, EditorOpenError> {
    let requested = path.clone();
    if meta.len > drawio::MAX_DOCUMENT_BYTES as u64 {
        return Ok(Loaded::Drawio(LoadedDrawio {
            path,
            bytes: Arc::from([]),
            source: Err(drawio::DrawioError::TooLarge),
            mtime: meta.mtime,
        }));
    }
    let bytes = h
        .read_file(&path, drawio::MAX_DOCUMENT_BYTES as u64)
        .map_err(|error| {
            EditorOpenError::Message(t_fmt(
                L10nKey::EditorCantRead,
                &[
                    ("path", &requested.display().to_string()),
                    ("e", &error.to_string()),
                ],
            ))
        })?;
    Ok(loaded_drawio(path, meta.mtime, bytes))
}

fn loaded_drawio(path: PathBuf, mtime: Option<MTime>, bytes: Vec<u8>) -> Loaded {
    let source = drawio::parse(&bytes);
    Loaded::Drawio(LoadedDrawio {
        path,
        bytes: Arc::from(bytes),
        source,
        mtime,
    })
}

/// Reads an image under the image budget and decodes it, still on the Host's
/// thread. Only an unreadable file is an open failure; everything the decoder
/// says becomes the document's own visible state.
fn load_image(
    h: &dyn lyrel_core::host::Host,
    path: PathBuf,
    format: ImageFormat,
    meta: lyrel_core::host::Meta,
) -> Result<Loaded, EditorOpenError> {
    let requested = path.clone();
    read_image(h, path, format, meta)
        .map(|image| Loaded::Image(Box::new(image)))
        .map_err(|error| {
            EditorOpenError::Message(t_fmt(
                L10nKey::EditorCantRead,
                &[
                    ("path", &requested.display().to_string()),
                    ("e", &error.to_string()),
                ],
            ))
        })
}

fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

fn is_pdf_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-")
}

/// Read a PDF under the same bounded, versioned Host session as a picture.
/// Parse/decrypt failures are part of the document, so only the read itself
/// can fail the open.
fn load_pdf(
    h: &dyn lyrel_core::host::Host,
    path: PathBuf,
    meta: lyrel_core::host::Meta,
) -> Result<Loaded, EditorOpenError> {
    let requested = path.clone();
    let shown = path.clone();
    read_pdf(h, path, meta)
        .map(|(content, mtime)| Loaded::Pdf {
            path: requested,
            mtime,
            content,
        })
        .map_err(|error| {
            EditorOpenError::Message(t_fmt(
                L10nKey::EditorCantRead,
                &[
                    ("path", &shown.display().to_string()),
                    ("e", &error.to_string()),
                ],
            ))
        })
}

fn read_pdf(
    h: &dyn lyrel_core::host::Host,
    path: PathBuf,
    meta: lyrel_core::host::Meta,
) -> std::io::Result<(PdfLoaded, Option<MTime>)> {
    let mut mtime = meta.mtime;
    if meta.len > PDF_MAX_BYTES {
        return Ok((
            PdfLoaded::Failed(t(L10nKey::EditorPdfTooLarge).to_string().into()),
            mtime,
        ));
    }
    let (bound, bytes) = images::read_bytes(
        h,
        &path,
        PDF_MAX_BYTES,
        &lyrel_document::CancelToken::new(),
        |_| {},
    )?;
    mtime = bound.mtime;
    Ok((pdf_content(bytes), mtime))
}

fn pdf_content(bytes: Vec<u8>) -> PdfLoaded {
    let bytes = Arc::new(bytes);
    match lyrel_document::pdf::PdfDocument::load(bytes.clone(), "") {
        Ok(document) => PdfLoaded::Ready(Arc::new(document)),
        Err(lyrel_document::pdf::LoadError::Locked) => PdfLoaded::Locked(bytes),
        Err(lyrel_document::pdf::LoadError::Other(message)) => PdfLoaded::Failed(message.into()),
    }
}

/// 图片的读取只有一种失败：Host 读不出来。字节读到了但不能解码，是文档
/// 自己的状态，由调用者装进缓冲区。
fn read_image(
    h: &dyn lyrel_core::host::Host,
    path: PathBuf,
    format: ImageFormat,
    meta: lyrel_core::host::Meta,
) -> std::io::Result<LoadedImage> {
    let mut mtime = meta.mtime;
    let result = if meta.len > IMAGE_MAX_BYTES {
        // Not worth reading to say they are too many.
        Err(SharedString::from(images::too_large().to_string()))
    } else {
        let (bound, bytes) = images::read_bytes(
            h,
            &path,
            IMAGE_MAX_BYTES,
            &lyrel_document::CancelToken::new(),
            |_| {},
        )?;
        // The picture and the mtime recorded for later external-change
        // checks come from the version that was actually opened.
        mtime = bound.mtime;
        image_document::decode_loaded(bytes, format)
    };
    Ok(LoadedImage {
        path,
        claimed: Some(format),
        mtime,
        result,
    })
}

fn decode_file(
    path: &Path,
    bytes: &[u8],
) -> std::io::Result<Option<lyrel_document::text::Decoded>> {
    if is_markdown_path(path)
        || is_svg_path(path)
        || is_json_path(path)
        || is_yaml_path(path)
        || is_toml_path(path)
        || is_csv_path(path)
        || is_xml_path(path)
    {
        lyrel_document::text::decode_source(bytes)
    } else {
        Ok(lyrel_document::text::decode(bytes))
    }
}

/// Collects the `.editorconfig` files that apply to `path`, nearest first,
/// stopping at the first one that declares itself the root.
fn read_editorconfig(h: &dyn lyrel_core::host::Host, path: &Path) -> EditorConfig {
    let mut configs = Vec::new();
    for dir in lyrel_core::host::path::ancestors(path, h.separator())
        .into_iter()
        .skip(1)
        .take(EDITORCONFIG_DEPTH)
    {
        let file = h.join(&dir, lyrel_document::text::EDITORCONFIG);
        let Ok(bytes) = h.read_file(&file, 64 * 1024) else {
            continue;
        };
        let contents = String::from_utf8_lossy(&bytes).into_owned();
        let root = lyrel_document::text::is_root(&contents);
        configs.push((dir, contents));
        if root {
            break;
        }
    }
    lyrel_document::text::editorconfig_for(path, &configs)
}
/// What a watcher saw at a path: the file's modification time, or that it
/// is not there any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Observed {
    Present(Option<MTime>),
    Missing,
}

#[derive(Debug, PartialEq, Eq)]
enum ExternalChange {
    Ignore,
    Conflict,
    Deleted,
    Reload,
}

fn classify_external_change(
    saving: bool,
    dirty: bool,
    disk_mtime: Option<MTime>,
    observed: Observed,
) -> ExternalChange {
    if saving {
        return ExternalChange::Ignore;
    }
    let observed = match observed {
        Observed::Missing => return ExternalChange::Deleted,
        Observed::Present(m) => m,
    };
    if observed.is_some() && observed == disk_mtime {
        return ExternalChange::Ignore;
    }
    if dirty {
        ExternalChange::Conflict
    } else {
        ExternalChange::Reload
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mt(secs: i64, nanos: u32) -> Option<MTime> {
        Some(MTime { secs, nanos })
    }

    #[test]
    fn external_changes_are_told_apart_from_our_own_saves() {
        let ours = mt(100, 0);
        let seen = |m| Observed::Present(m);
        assert_eq!(
            classify_external_change(false, false, ours, seen(ours)),
            ExternalChange::Ignore
        );
        assert_eq!(
            classify_external_change(false, false, ours, seen(mt(101, 0))),
            ExternalChange::Reload
        );
        assert_eq!(
            classify_external_change(false, true, ours, seen(mt(101, 0))),
            ExternalChange::Conflict
        );
        assert_eq!(
            classify_external_change(false, false, mt(100, 0), seen(mt(100, 1))),
            ExternalChange::Reload
        );
        assert_eq!(
            classify_external_change(true, false, ours, seen(mt(101, 0))),
            ExternalChange::Ignore
        );
        assert_eq!(
            classify_external_change(false, false, None, seen(None)),
            ExternalChange::Reload
        );
    }

    #[test]
    fn a_file_that_vanished_is_reported_deleted_whether_or_not_it_was_edited() {
        assert_eq!(
            classify_external_change(false, false, mt(1, 0), Observed::Missing),
            ExternalChange::Deleted
        );
        assert_eq!(
            classify_external_change(false, true, mt(1, 0), Observed::Missing),
            ExternalChange::Deleted
        );
        // Our save replaces by rename; the watcher can catch the gap between.
        assert_eq!(
            classify_external_change(true, false, mt(1, 0), Observed::Missing),
            ExternalChange::Ignore
        );
    }

    #[test]
    fn read_editorconfig_walks_windows_remote_ancestors() {
        use lyrel_core::host::{
            ContentLimits, ContentQuery, ContentResults, Entry, Host, HostId, Meta, Output,
            SearchHit, ShellInventory, WatchSub,
        };
        use std::io;
        use std::sync::Mutex;

        struct WinConfigHost {
            probed: Mutex<Vec<PathBuf>>,
        }
        impl Host for WinConfigHost {
            fn id(&self) -> HostId {
                HostId::from_connection_key("ssh-direct:win@box:22")
            }
            fn os(&self) -> Option<&str> {
                Some("windows")
            }
            fn separator(&self) -> char {
                '\\'
            }
            fn is_absolute(&self, p: &Path) -> bool {
                lyrel_core::host::path::is_absolute(p, '\\')
            }
            fn read_dir(&self, _: &Path, _: Option<&Path>) -> io::Result<Vec<Entry>> {
                unimplemented!()
            }
            fn stat(&self, _: &Path) -> io::Result<Meta> {
                unimplemented!()
            }
            fn read_file(&self, p: &Path, _: u64) -> io::Result<Vec<u8>> {
                self.probed.lock().unwrap().push(p.to_path_buf());
                if p == Path::new(r"C:\work\proj\.editorconfig") {
                    Ok(b"root = true\n[src/*.rs]\nindent_size = 2\nend_of_line = crlf\n".to_vec())
                } else {
                    Err(io::Error::new(io::ErrorKind::NotFound, "not found"))
                }
            }
            fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
                Ok(p.to_path_buf())
            }
            fn search(
                &self,
                _: &[PathBuf],
                _: &str,
                _: usize,
                _: usize,
                _: bool,
            ) -> io::Result<Vec<SearchHit>> {
                unimplemented!()
            }
            fn search_content(
                &self,
                _: &[PathBuf],
                _: &ContentQuery,
                _: &ContentLimits,
            ) -> io::Result<ContentResults> {
                unimplemented!()
            }
            fn write_file(&self, _: &Path, _: &[u8]) -> io::Result<Meta> {
                unimplemented!()
            }
            fn create_file_new(&self, _: &Path) -> io::Result<()> {
                unimplemented!()
            }
            fn create_dir(&self, _: &Path, _: bool) -> io::Result<()> {
                unimplemented!()
            }
            fn remove(&self, _: &Path, _: bool) -> io::Result<()> {
                unimplemented!()
            }
            fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
                unimplemented!()
            }
            fn repo_root(&self, _: &Path) -> io::Result<Option<PathBuf>> {
                unimplemented!()
            }
            fn git(&self, _: &Path, _: &[&str]) -> io::Result<Output> {
                unimplemented!()
            }
            fn shells(&self) -> io::Result<ShellInventory> {
                unimplemented!()
            }
            fn watch(&self, _: &[PathBuf]) -> io::Result<WatchSub> {
                unimplemented!()
            }
        }

        let host = WinConfigHost {
            probed: Mutex::new(Vec::new()),
        };
        let cfg = read_editorconfig(&host, Path::new(r"C:\work\proj\src\lib.rs"));
        assert_eq!(cfg.indent_size, Some(2));
        assert_eq!(
            cfg.end_of_line,
            Some(lyrel_document::text::LineEnding::CrLf)
        );
        // Stopped at `root = true` in `C:\work\proj\.editorconfig` after probing `src`.
        assert_eq!(
            host.probed.lock().unwrap().as_slice(),
            &[
                PathBuf::from(r"C:\work\proj\src\.editorconfig"),
                PathBuf::from(r"C:\work\proj\.editorconfig"),
            ]
        );
    }
}
