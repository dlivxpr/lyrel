//! Host-backed, opt-in, multi-server Language Server Protocol (LSP) engine.
//!
//! One [`LspStore`] per process holds every running language server and every
//! open code document across both local and remote [`SharedHost`]s (SSH, WSL,
//! LocalStdio).
//!
//! - Servers are keyed by `(HostId, server_id, root)` and spawned strictly
//!   through `Host::resolve_executable` + `Host::spawn_stdio` off the UI thread.
//! - Documents are keyed by `(HostId, path)` and may attach multiple servers
//!   concurrently (e.g., `pyright` + `ruff`, or `typescript-language-server` +
//!   `eslint`).
//! - Diagnostics, code actions, and workspace symbols are aggregated across
//!   all capable active servers with source attribution; primary capabilities
//!   (completion, hover, definition, references, signature help, document
//!   symbols, formatting, rename) route to the first capable server in
//!   configured order, respecting explicit `LspLanguageConfig::formatter`.
//! - Activation follows per-host defaults (`lsp_local_mode` /
//!   `lsp_remote_mode`: `on_demand`, `auto`, `off`) combined with persisted
//!   per-workspace opt-in (`lsp_workspace_opt_in`).

pub mod client;
pub mod convert;
pub mod editor;
pub mod locations;
pub mod popups;
pub mod providers;
pub mod rpc;
pub mod servers;
pub mod signature;
pub mod symbols;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{
    EditorState, GutterDecorationCollection, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle,
};
use gpui_kit::component::{ActiveTheme as _, Rope};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, BorrowAppContext as _, Entity, EntityId, Global,
    Subscription, WeakEntity,
};
use lsp_types::{ServerCapabilities, TextDocumentSyncKind, Uri};
use lyrel_core::core::config::Config as CoreConfig;
use lyrel_core::core::lsp::{LspActivationMode, SemanticTokensMode};
use lyrel_core::host::{HostId, SharedHost, StdioProcessSpec};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};

pub use self::client::{LspClient, ServerEvent};
use self::convert::Encoding;
use self::rpc::ResponseError;
use self::servers::EffectiveServerSpec;
use crate::code_editor::BufferId;

pub use self::editor::LspBuffer;
pub use locations::{Found, WorkspaceHit};

/// How long typing may go on before the server hears about it. Requests
/// (completion, hover…) send any change still waiting first, so this only
/// decides how soon diagnostics catch up after a pause.
const CHANGE_DEBOUNCE: Duration = Duration::from_millis(150);

/// How long typing must pause before the outline is asked for again. Longer
/// than [`CHANGE_DEBOUNCE`]: nobody reads the breadcrumbs mid-word.
const SYMBOLS_DEBOUNCE: Duration = Duration::from_millis(500);

/// How long the cursor must rest before `textDocument/documentHighlight` is
/// requested for matching symbol occurrences.
const HIGHLIGHT_DEBOUNCE: Duration = Duration::from_millis(150);

/// Crashes allowed within [`CRASH_WINDOW`] before a server is left down.
const MAX_CRASHES: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(180);

/// How long a program that was not on `PATH` is believed to still be
/// missing — long enough that opening ten files does not scan `PATH` ten
/// times, short enough that installing it mid-session is noticed.
const MISSING_RECHECK: Duration = Duration::from_secs(30);

/// Percent-encoding set for individual `file://` URI path segments.
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// Identity of a document inside [`LspStore`]: scoped by both host and path.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DocKey {
    pub host: HostId,
    pub path: PathBuf,
}

impl DocKey {
    pub fn new(host: HostId, path: impl Into<PathBuf>) -> Self {
        Self {
            host,
            path: path.into(),
        }
    }
}

/// Identity of a running language server inside [`LspStore`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServerKey {
    pub host: HostId,
    pub server_id: String,
    pub root: PathBuf,
}

impl ServerKey {
    pub fn new(host: HostId, server_id: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self {
            host,
            server_id: server_id.into(),
            root: root.into(),
        }
    }
}

/// Default persistence key for `Config::lsp_workspace_opt_in` when no custom
/// host key string is supplied.
pub fn default_host_key(host: HostId) -> String {
    if host.is_local() {
        "local".to_owned()
    } else {
        format!("host-{}", host.0)
    }
}

/// Capability selector used for multi-server routing and aggregation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LspCapability {
    Completion,
    Hover,
    Definition,
    TypeDefinition,
    Implementation,
    References,
    SignatureHelp,
    DocumentSymbol,
    DocumentHighlight,
    Formatting,
    Rename,
    CodeAction,
    WorkspaceSymbol,
    SemanticTokens,
    DocumentColor,
}

/// Active `window/workDoneProgress` (`$/progress`) state for one server token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerProgressInfo {
    pub title: String,
    pub message: Option<String>,
    pub percentage: Option<u32>,
}

/// Lifecycle state of one configured server in a workspace snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerEntryState {
    Off,
    Starting,
    Running,
    Missing,
    Down,
    Unsupported,
}

/// Per-server status row surfaced in the status-bar LSP capsule menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerStatusEntry {
    pub key: ServerKey,
    pub server_id: String,
    pub display_name: String,
    pub state: ServerEntryState,
    pub progress: Option<ServerProgressInfo>,
}

/// Aggregate LSP status snapshot for one open document / workspace, used to
/// render the clickable status-bar LSP capsule and its popover menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLspSnapshot {
    pub host_id: HostId,
    pub host_key: String,
    pub workspace_root: PathBuf,
    pub mode: LspActivationMode,
    pub workspace_opted_in: Option<bool>,
    pub active: bool,
    pub host_supported: bool,
    pub errors: usize,
    pub warnings: usize,
    pub servers: Vec<ServerStatusEntry>,
}

impl WorkspaceLspSnapshot {
    /// Concise status-bar capsule label summarizing the workspace's LSP state.
    pub fn capsule_label(&self) -> String {
        if !self.host_supported {
            return t(L10nKey::LspCapsuleUnsupported).to_owned();
        }
        if self.mode == LspActivationMode::Off {
            return t(L10nKey::LspCapsuleOff).to_owned();
        }
        if !self.active {
            return t(L10nKey::LspCapsuleOffClickToStart).to_owned();
        }
        if let Some(indexing) = self.servers.iter().find(|s| s.progress.is_some())
            && let Some(prog) = &indexing.progress
        {
            let detail = match prog.percentage {
                Some(pct) => format!("{} {pct}%", prog.title),
                None => format!("{}…", prog.title),
            };
            return format!("{} · {detail}", indexing.display_name);
        }
        let running: Vec<&ServerStatusEntry> = self
            .servers
            .iter()
            .filter(|s| s.state == ServerEntryState::Running)
            .collect();
        if let Some(first) = running.first() {
            let extra = running.len().saturating_sub(1);
            let name = if extra > 0 {
                format!("{} +{extra}", first.display_name)
            } else {
                first.display_name.clone()
            };
            return format!("{name} · {}E {}W", self.errors, self.warnings);
        }
        if let Some(starting) = self
            .servers
            .iter()
            .find(|s| s.state == ServerEntryState::Starting)
        {
            return t_fmt(
                L10nKey::LspServerStarting,
                &[("name", &starting.display_name)],
            );
        }
        if let Some(down) = self
            .servers
            .iter()
            .find(|s| s.state == ServerEntryState::Down)
        {
            return t_fmt(L10nKey::LspServerDown, &[("name", &down.display_name)]);
        }
        if let Some(missing) = self
            .servers
            .iter()
            .find(|s| s.state == ServerEntryState::Missing)
        {
            return t_fmt(
                L10nKey::LspServerMissing,
                &[("name", &missing.display_name)],
            );
        }
        t(L10nKey::LspCapsuleOff).to_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Resolving executable and spawning stdio process off the UI thread.
    Resolving,
    Starting,
    Running,
    Stopping,
    /// Crashed more than [`MAX_CRASHES`] times, or failed to start on restart.
    Dead,
}

struct Server {
    spec: EffectiveServerSpec,
    host: SharedHost,
    /// Human-readable server label (display name or resolved binary name).
    label: String,
    generation: u64,
    phase: Phase,
    client: Option<Arc<LspClient>>,
    caps: Rc<ServerCapabilities>,
    encoding: Encoding,
    crashes: Vec<Instant>,
    idle_seq: u64,
    progress: BTreeMap<String, ServerProgressInfo>,
    _tasks: Vec<gpui_kit::Task<()>>,
}

struct Doc {
    host: SharedHost,
    host_key: String,
    uri: Uri,
    language_id: &'static str,
    /// Workspace root used for opt-in persistence (discovered off the UI thread).
    workspace_root: Option<PathBuf>,
    /// Whether `host.supports_lsp_process()` returned true.
    host_supported: bool,
    /// Configured `(EffectiveServerSpec, root)` pairs discovered off the UI thread.
    discovered_servers: Vec<(EffectiveServerSpec, PathBuf)>,
    /// Active server keys attached to this document in priority order.
    servers: Vec<ServerKey>,
    /// Optional explicit formatter server id from `LspLanguageConfig::formatter`.
    formatter_server_id: Option<String>,
    version: i32,
    owner: WeakEntity<EditorState>,
    popups: WeakEntity<popups::EditorPopups>,
    owner_id: BufferId,
    /// The window-level editor (`EditorPanelState`) that holds the owning buffer.
    app_id: EntityId,
    app: WeakEntity<crate::code_editor::EditorPanelState>,
    /// Where the owning buffer is drawn, once known — edits the server asks
    /// for are applied through it.
    window: Option<AnyWindowHandle>,
    /// The text the servers last heard.
    sent: Option<Rope>,
    /// An edit the servers have not heard about yet.
    dirty: bool,
    change_seq: u64,
    symbols_seq: u64,
    /// Document-highlight range decorations managed on `owner`.
    highlights: Option<RangeDecorationCollection>,
    last_cursor: Option<usize>,
    highlight_seq: u64,
    _cursor_observe: Option<Subscription>,
    /// Per-server diagnostic buckets (keyed by `server_id`) with each server's
    /// negotiated position encoding and source-labeled diagnostics.
    diagnostics_by_server: HashMap<String, (Encoding, Vec<lsp_types::Diagnostic>)>,
    /// Merged problem counts `(errors, warnings)` across all server buckets.
    problems: (usize, usize),
    /// Gutter severity markers synchronized with this document's diagnostics.
    gutter_decorations: Option<GutterDecorationCollection>,
}

impl Doc {
    fn recompute_problems(&mut self) {
        let mut errors = 0;
        let mut warnings = 0;
        for (_, diags) in self.diagnostics_by_server.values() {
            let (e, w) = convert::count_problems(diags);
            errors += e;
            warnings += w;
        }
        self.problems = (errors, warnings);
    }

    fn diagnostics_for_server(&self, server_id: &str) -> Vec<lsp_types::Diagnostic> {
        self.diagnostics_by_server
            .get(server_id)
            .map(|(_, d)| d.clone())
            .unwrap_or_default()
    }

    fn all_editor_diagnostics(&self, text: &Rope) -> Vec<lsp_types::Diagnostic> {
        let mut out = Vec::new();
        for (enc, diags) in self.diagnostics_by_server.values() {
            out.extend(convert::diagnostics_to_editor(text, diags, *enc));
        }
        out
    }
}

/// Legacy single-server status summary kept for lightweight callers (e.g.
/// context menu gating). Use [`LspStore::workspace_snapshot`] for the rich
/// multi-server status-bar capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspStatus {
    Off,
    Unsupported,
    Missing(String),
    Starting(String),
    Running {
        name: String,
        errors: usize,
        warnings: usize,
    },
    Down(String),
}

/// How [`LspStore::context`] brings the server up to date before a request.
pub enum Freshen<'a> {
    /// With this text — the caller's view of the buffer, from inside the
    /// buffer's own update, where the buffer cannot be read.
    Text(&'a Rope),
    /// Not at all: the caller is inside the buffer's update and has no text
    /// to offer, and the request does not depend on it.
    Skip,
}

/// Everything a request about one document needs from one server, taken in one borrow.
#[derive(Clone)]
pub struct DocContext {
    pub host: SharedHost,
    pub server_id: String,
    pub server_name: String,
    pub client: Arc<LspClient>,
    pub uri: Uri,
    pub encoding: Encoding,
    pub caps: Rc<ServerCapabilities>,
    /// This server's raw diagnostics for this document, in its own columns.
    pub diagnostics: Vec<lsp_types::Diagnostic>,
    /// The project root this server was started on.
    pub root: PathBuf,
    /// Document version last sent to attached servers.
    pub version: i32,
    /// Monotonic epoch bumped on `workspace/semanticTokens/refresh` or mode changes.
    pub semantic_tokens_epoch: u64,
}

#[derive(Default)]
pub struct LspStore {
    servers: HashMap<ServerKey, Server>,
    docs: HashMap<DocKey, Doc>,
    /// Programs missing on a host, keyed by `(HostId, server_id)`.
    missing: HashMap<(HostId, String), Instant>,
    next_generation: u64,
    /// Each window editor's way to offer its buffers again when settings
    /// change. Returns `false` once the window is gone.
    windows: HashMap<EntityId, Resync>,
    /// Last seen activation modes to detect global config changes.
    last_modes: (LspActivationMode, LspActivationMode),
    /// Last seen semantic tokens mode to detect setting toggles.
    last_semantic_tokens_mode: SemanticTokensMode,
    /// Monotonic counter bumped on `workspace/semanticTokens/refresh` or
    /// `editor_semantic_tokens` changes so cached full-document tokens refresh.
    semantic_tokens_epoch: u64,
    _subscriptions: Vec<Subscription>,
}

pub type Resync = Rc<dyn Fn(&mut App) -> bool>;

impl Global for LspStore {}

fn try_store_mut(cx: &mut App) -> Option<&mut LspStore> {
    cx.has_global::<LspStore>()
        .then(|| cx.global_mut::<LspStore>())
}

/// Convert a path on `host` (with `separator` `'/'` or `'\\'`) to a `file://` URI.
///
/// Works cross-platform: a Windows desktop client can encode Linux remote paths
/// (`/home/user/repo/a.rs` -> `file:///home/user/repo/a.rs`) and a macOS
/// client can encode Windows remote paths (`C:\repo\a.rs` -> `file:///C:/repo/a.rs`).
pub fn path_to_uri_for_host(path: &Path, separator: char) -> Option<Uri> {
    if separator == '/' {
        let raw = path.to_string_lossy();
        if !raw.starts_with('/') {
            return None;
        }
        let mut encoded = String::from("file://");
        if raw == "/" {
            encoded.push('/');
        } else {
            for seg in raw.split('/').skip(1) {
                encoded.push('/');
                encoded.push_str(&utf8_percent_encode(seg, PATH_SEGMENT_ENCODE_SET).to_string());
            }
        }
        return encoded.parse().ok();
    }
    #[cfg(windows)]
    {
        url::Url::from_file_path(path).ok()?.as_str().parse().ok()
    }
    #[cfg(not(windows))]
    {
        let raw = path.to_string_lossy().replace('\\', "/");
        let bytes = raw.as_bytes();
        if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
            return None;
        }
        let mut encoded = String::from("file:///");
        for (i, seg) in raw.split('/').enumerate() {
            if i > 0 {
                encoded.push('/');
            }
            if i == 0 {
                encoded.push_str(seg);
            } else {
                encoded.push_str(&utf8_percent_encode(seg, PATH_SEGMENT_ENCODE_SET).to_string());
            }
        }
        encoded.parse().ok()
    }
}

/// Convert a `file://` URI back into a path for a host with `separator`.
pub fn uri_to_path_for_host(uri: &Uri, separator: char) -> Option<PathBuf> {
    let url = url::Url::parse(uri.as_str()).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    if separator == '/' {
        let decoded = percent_decode_str(url.path()).decode_utf8().ok()?;
        return Some(PathBuf::from(decoded.as_ref()));
    }
    #[cfg(windows)]
    {
        url.to_file_path().ok()
    }
    #[cfg(not(windows))]
    {
        let decoded = percent_decode_str(url.path()).decode_utf8().ok()?;
        let stripped = decoded.strip_prefix('/').unwrap_or(&decoded);
        Some(PathBuf::from(stripped.replace('/', "\\")))
    }
}

pub fn path_to_uri(path: &Path) -> Option<Uri> {
    path_to_uri_for_host(path, std::path::MAIN_SEPARATOR)
}

pub fn uri_to_path(uri: &Uri) -> Option<PathBuf> {
    uri_to_path_for_host(uri, std::path::MAIN_SEPARATOR)
}

/// An absolute path for a test, spelled for this platform: `/p/a.rs` as
/// given, `C:\p\a.rs` on Windows, where a leading slash alone is not
/// absolute and so has no `file://` URI.
#[cfg(test)]
pub fn test_path(unix: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:{}", unix.replace('/', "\\")))
    } else {
        PathBuf::from(unix)
    }
}

fn activation_mode_for_host(host_id: HostId, cfg: &CoreConfig) -> LspActivationMode {
    if host_id.is_local() {
        cfg.lsp_local_mode
    } else {
        cfg.lsp_remote_mode
    }
}

fn should_activate_workspace(
    host_id: HostId,
    host_key: &str,
    workspace_root: &Path,
    cfg: &CoreConfig,
) -> bool {
    let mode = activation_mode_for_host(host_id, cfg);
    let root_str = workspace_root.to_string_lossy();
    let opt_in = cfg.lsp_workspace_opted_in(host_key, &root_str);
    match mode {
        LspActivationMode::Off => false,
        LspActivationMode::Auto => opt_in != Some(false),
        LspActivationMode::OnDemand => opt_in == Some(true),
    }
}

fn server_supports_capability(caps: &ServerCapabilities, cap: LspCapability) -> bool {
    use lsp_types::OneOf;
    match cap {
        LspCapability::Completion => caps.completion_provider.is_some(),
        LspCapability::Hover => caps.hover_provider.is_some(),
        LspCapability::Definition => caps.definition_provider.is_some(),
        LspCapability::TypeDefinition => caps.type_definition_provider.is_some(),
        LspCapability::Implementation => caps.implementation_provider.is_some(),
        LspCapability::References => caps.references_provider.is_some(),
        LspCapability::SignatureHelp => caps.signature_help_provider.is_some(),
        LspCapability::DocumentSymbol => matches!(
            &caps.document_symbol_provider,
            Some(OneOf::Left(true) | OneOf::Right(_))
        ),
        LspCapability::DocumentHighlight => caps.document_highlight_provider.is_some(),
        LspCapability::Formatting => caps.document_formatting_provider.is_some(),
        LspCapability::Rename => caps.rename_provider.is_some(),
        LspCapability::CodeAction => caps.code_action_provider.is_some(),
        LspCapability::WorkspaceSymbol => caps.workspace_symbol_provider.is_some(),
        LspCapability::SemanticTokens => caps.semantic_tokens_provider.is_some(),
        LspCapability::DocumentColor => caps.color_provider.is_some(),
    }
}

enum DiscoveryOutcome {
    Unsupported,
    Ready {
        workspace_root: PathBuf,
        server_roots: Vec<(EffectiveServerSpec, PathBuf)>,
    },
}

enum SpawnOutcome {
    Missing,
    Failed(String),
    Started {
        label: String,
        handle: lyrel_core::host::StdioProcessHandle,
    },
}

impl LspStore {
    fn ensure(cx: &mut App) {
        if cx.try_global::<LspStore>().is_some() {
            return;
        }
        let quit = cx.on_app_quit(LspStore::on_quit);
        let config = cx.observe_global::<lyrel_ui_base::config::Config>(|cx| {
            let (modes, semantic_mode) = {
                let cfg = cx.global::<lyrel_ui_base::config::Config>();
                (
                    (cfg.lsp_local_mode, cfg.lsp_remote_mode),
                    cfg.editor_semantic_tokens,
                )
            };
            if cx.try_global::<LspStore>().is_none() {
                return;
            }
            cx.update_global::<LspStore, _>(|store, cx| {
                store.on_config_changed(modes, semantic_mode, cx)
            });
        });
        let (last_modes, last_semantic_tokens_mode) = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map(|c| {
                (
                    (c.lsp_local_mode, c.lsp_remote_mode),
                    c.editor_semantic_tokens,
                )
            })
            .unwrap_or((
                (LspActivationMode::OnDemand, LspActivationMode::OnDemand),
                SemanticTokensMode::Combined,
            ));
        cx.set_global(LspStore {
            last_modes,
            last_semantic_tokens_mode,
            _subscriptions: vec![quit, config],
            ..Default::default()
        });
    }

    fn update<R>(cx: &mut App, f: impl FnOnce(&mut LspStore, &mut App) -> R) -> R {
        Self::ensure(cx);
        cx.update_global::<LspStore, _>(f)
    }

    // ---- The editor's side ----

    /// Remembers how a window's editor offers its buffers, so turning LSP
    /// back on can ask every window for them again.
    pub fn register_window(app_id: EntityId, resync: Resync, cx: &mut App) {
        Self::update(cx, |store, _| {
            store.windows.entry(app_id).or_insert(resync);
        });
    }

    fn on_config_changed(
        &mut self,
        modes: (LspActivationMode, LspActivationMode),
        semantic_mode: SemanticTokensMode,
        cx: &mut App,
    ) {
        let prev = std::mem::replace(&mut self.last_modes, modes);
        let prev_semantic = std::mem::replace(&mut self.last_semantic_tokens_mode, semantic_mode);
        let was_enabled = prev.0 != LspActivationMode::Off || prev.1 != LspActivationMode::Off;
        let now_enabled = modes.0 != LspActivationMode::Off || modes.1 != LspActivationMode::Off;

        if !now_enabled {
            if !self.docs.is_empty() || !self.servers.is_empty() {
                self.close_all(cx);
            }
            return;
        }

        // Reconcile existing docs against updated modes / opt-ins.
        self.reconcile_docs_with_config(cx);

        if prev_semantic != semantic_mode {
            self.semantic_tokens_epoch = self.semantic_tokens_epoch.wrapping_add(1);
            let inputs: Vec<Entity<EditorState>> = self
                .docs
                .values()
                .filter_map(|d| d.owner.upgrade())
                .collect();
            for input in inputs {
                input.update(cx, |state, cx| {
                    state.refresh(cx);
                });
            }
        }

        // If LSP just transitioned from completely Off to enabled, ask every
        // window to re-offer its buffers (deferred to avoid re-entrant borrows).
        if !was_enabled && now_enabled {
            let windows: Vec<(EntityId, Resync)> = self
                .windows
                .iter()
                .map(|(id, r)| (*id, r.clone()))
                .collect();
            cx.defer(move |cx| {
                let gone: Vec<EntityId> = windows
                    .into_iter()
                    .filter(|(_, resync)| !resync(cx))
                    .map(|(id, _)| id)
                    .collect();
                if let Some(store) = try_store_mut(cx) {
                    for id in gone {
                        store.windows.remove(&id);
                    }
                }
            });
        }
    }

    fn reconcile_docs_with_config(&mut self, cx: &mut App) {
        let cfg = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let keys: Vec<DocKey> = self.docs.keys().cloned().collect();
        for doc_key in keys {
            let Some((host_id, host_key, workspace_root, supported, has_servers)) =
                self.docs.get(&doc_key).map(|d| {
                    (
                        d.host.id(),
                        d.host_key.clone(),
                        d.workspace_root.clone(),
                        d.host_supported,
                        !d.servers.is_empty(),
                    )
                })
            else {
                continue;
            };
            let Some(workspace_root) = workspace_root else {
                continue;
            };
            if !supported {
                continue;
            }
            let active = should_activate_workspace(host_id, &host_key, &workspace_root, &cfg);
            if active && !has_servers {
                self.attach_doc_servers(&doc_key, cx);
            } else if !active && has_servers {
                self.detach_doc_servers(&doc_key, true, cx);
            }
        }
    }

    /// Enable or disable LSP for `(host_id, workspace_root)`, persisting the
    /// choice in global `Config::lsp_workspace_opt_in` and immediately starting
    /// or stopping servers for open documents in that workspace.
    pub fn set_workspace_enabled(
        host_id: HostId,
        host_key: &str,
        workspace_root: &Path,
        enabled: bool,
        cx: &mut App,
    ) {
        let root_str = workspace_root.to_string_lossy().into_owned();
        if cx.try_global::<lyrel_ui_base::config::Config>().is_some() {
            cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
                cfg.set_lsp_workspace_opt_in(host_key, &root_str, enabled);
                cfg.save();
            });
        }
        let workspace_root = workspace_root.to_path_buf();
        Self::update(cx, |store, cx| {
            let matching_docs: Vec<DocKey> = store
                .docs
                .iter()
                .filter(|(k, d)| {
                    k.host == host_id
                        && d.workspace_root.as_deref() == Some(workspace_root.as_path())
                })
                .map(|(k, _)| k.clone())
                .collect();
            for doc_key in matching_docs {
                if enabled {
                    store.attach_doc_servers(&doc_key, cx);
                } else {
                    store.detach_doc_servers(&doc_key, true, cx);
                }
            }
        });
    }

    /// Manually restart one server (whether currently running or `Dead`),
    /// clearing its crash history and missing cache and re-opening all attached
    /// documents on the restarted instance.
    pub fn restart_server(key: &ServerKey, cx: &mut App) {
        Self::update(cx, |store, cx| {
            store.missing.remove(&(key.host, key.server_id.clone()));
            let existing = store
                .servers
                .get(key)
                .map(|s| (s.spec.clone(), s.host.clone()));
            let spec_and_host = existing.or_else(|| {
                let cfg = cx
                    .try_global::<lyrel_ui_base::config::Config>()
                    .map(|c| c.0.clone())
                    .unwrap_or_default();
                let spec = servers::effective_server_spec(&key.server_id, &cfg)?;
                let host = store
                    .docs
                    .values()
                    .find(|d| d.host.id() == key.host)
                    .map(|d| d.host.clone())?;
                Some((spec, host))
            });
            let Some((spec, host)) = spec_and_host else {
                return;
            };
            if let Some(old) = store.servers.remove(key)
                && let Some(client) = old.client
            {
                client.notify_raw("exit", Value::Null);
                client.kill_async();
            }
            // Ensure docs expecting this server have it attached.
            let attached_docs: Vec<DocKey> = store
                .docs
                .iter()
                .filter(|(dk, d)| {
                    dk.host == key.host
                        && (d.servers.contains(key)
                            || d.discovered_servers
                                .iter()
                                .any(|(s, r)| s.id == key.server_id && r == &key.root))
                })
                .map(|(dk, _)| dk.clone())
                .collect();
            let mut to_dispose = Vec::new();
            for dk in &attached_docs {
                if let Some(doc) = store.docs.get_mut(dk) {
                    if !doc.servers.contains(key) {
                        doc.servers.push(key.clone());
                    }
                    doc.diagnostics_by_server.remove(&key.server_id);
                    doc.recompute_problems();
                    if doc.diagnostics_by_server.is_empty()
                        && let Some(col) = doc.gutter_decorations.take()
                    {
                        to_dispose.push(col);
                    }
                }
            }
            for col in to_dispose {
                col.dispose(cx);
            }
            store.ensure_server_started(key.clone(), spec, host, true, true, cx);
            store.notify_docs_of(key, cx);
        });
    }

    /// Brings the documents one window's editor owns in line with the
    /// buffers it has: opens the new ones, closes the ones that went away or
    /// moved, and leaves the rest alone. Cheap when nothing changed.
    pub fn sync_window(app_id: EntityId, buffers: Vec<LspBuffer>, cx: &mut App) {
        if buffers.is_empty() && cx.try_global::<LspStore>().is_none() {
            return;
        }
        Self::update(cx, |store, cx| {
            let stale: Vec<DocKey> = store
                .docs
                .iter()
                .filter(|(key, doc)| {
                    doc.owner.upgrade().is_none()
                        || (doc.app_id == app_id
                            && !buffers.iter().any(|b| {
                                b.id == doc.owner_id
                                    && b.host.id() == key.host
                                    && b.path == key.path
                            }))
                })
                .map(|(key, _)| key.clone())
                .collect();
            for key in stale {
                store.close_doc(&key, cx);
            }
            for buffer in buffers {
                let doc_key = DocKey::new(buffer.host.id(), buffer.path.clone());
                if !store.docs.contains_key(&doc_key) {
                    store.open_doc(app_id, buffer, cx);
                }
            }
        });
    }

    /// A buffer's text changed. Attached servers hear about it after a pause,
    /// or before the next request, whichever comes first.
    pub fn edited(input_id: BufferId, host_id: HostId, path: &Path, cx: &mut App) {
        let Some(store) = try_store_mut(cx) else {
            return;
        };
        let doc_key = DocKey::new(host_id, path.to_path_buf());
        let Some(doc) = store
            .docs
            .get_mut(&doc_key)
            .filter(|d| d.owner_id == input_id)
        else {
            return;
        };
        doc.dirty = true;
        doc.change_seq += 1;
        let seq = doc.change_seq;
        let current = move |cx: &App, key: &DocKey| {
            cx.try_global::<LspStore>()
                .and_then(|s| s.docs.get(key))
                .is_some_and(|d| d.change_seq == seq)
        };
        cx.spawn(async move |cx| {
            cx.background_executor().timer(CHANGE_DEBOUNCE).await;
            if !cx.update(|cx| current(cx, &doc_key)) {
                return;
            }
            cx.update(|cx| Self::update(cx, |store, cx| store.flush_from_owner(&doc_key, cx)));
            cx.background_executor()
                .timer(SYMBOLS_DEBOUNCE.saturating_sub(CHANGE_DEBOUNCE))
                .await;
            cx.update(|cx| {
                if current(cx, &doc_key) {
                    Self::update(cx, |store, cx| store.refresh_symbols(&doc_key, cx));
                }
            });
        })
        .detach();
    }

    /// A buffer was written to disk.
    pub fn saved(input_id: BufferId, host_id: HostId, path: &Path, cx: &mut App) {
        if cx.try_global::<LspStore>().is_none() {
            return;
        }
        let doc_key = DocKey::new(host_id, path.to_path_buf());
        Self::update(cx, |store, cx| {
            if !store
                .docs
                .get(&doc_key)
                .is_some_and(|d| d.owner_id == input_id)
            {
                return;
            }
            store.flush_from_owner(&doc_key, cx);
            let Some(doc) = store.docs.get(&doc_key) else {
                return;
            };
            let uri = doc.uri.clone();
            let sent = doc.sent.clone();
            let server_keys = doc.servers.clone();
            for key in server_keys {
                let Some(server) = store.servers.get(&key) else {
                    continue;
                };
                let Some(client) = server.client.as_ref() else {
                    continue;
                };
                let include_text = match &server.caps.text_document_sync {
                    Some(lsp_types::TextDocumentSyncCapability::Options(o)) => match &o.save {
                        Some(lsp_types::TextDocumentSyncSaveOptions::SaveOptions(s)) => {
                            s.include_text.unwrap_or(false)
                        }
                        _ => false,
                    },
                    _ => false,
                };
                client.notify::<lsp_types::notification::DidSaveTextDocument>(
                    lsp_types::DidSaveTextDocumentParams {
                        text_document: lsp_types::TextDocumentIdentifier::new(uri.clone()),
                        text: include_text
                            .then(|| sent.as_ref().map(|t| t.to_string()))
                            .flatten(),
                    },
                );
            }
        });
    }

    /// Rich workspace/server snapshot for the clickable status-bar LSP capsule.
    pub fn workspace_snapshot(
        host_id: HostId,
        path: &Path,
        language: &str,
        cx: &App,
    ) -> Option<WorkspaceLspSnapshot> {
        let cfg = cx.try_global::<lyrel_ui_base::config::Config>()?;
        let specs = servers::effective_servers_for_language(language, &cfg.0);
        if specs.is_empty() {
            return None;
        }
        let mode = activation_mode_for_host(host_id, &cfg.0);
        let store = cx.try_global::<LspStore>();
        let doc_key = DocKey::new(host_id, path.to_path_buf());
        let doc = store.and_then(|s| s.docs.get(&doc_key));

        let host_key = doc
            .map(|d| d.host_key.clone())
            .unwrap_or_else(|| default_host_key(host_id));
        let workspace_root = doc
            .and_then(|d| d.workspace_root.clone())
            .unwrap_or_else(|| {
                let sep = doc
                    .map(|d| d.host.separator())
                    .unwrap_or(std::path::MAIN_SEPARATOR);
                servers::host_parent(path, sep).unwrap_or_else(|| path.to_path_buf())
            });
        let host_supported = doc.map(|d| d.host_supported).unwrap_or(true);
        let root_str = workspace_root.to_string_lossy();
        let workspace_opted_in = cfg.lsp_workspace_opted_in(&host_key, &root_str);
        let active = host_supported
            && should_activate_workspace(host_id, &host_key, &workspace_root, &cfg.0);
        let (errors, warnings) = doc.map(|d| d.problems).unwrap_or((0, 0));

        let server_entries: Vec<ServerStatusEntry> = specs
            .into_iter()
            .map(|spec| {
                let root = doc
                    .and_then(|d| {
                        d.discovered_servers
                            .iter()
                            .find(|(s, _)| s.id == spec.id)
                            .map(|(_, r)| r.clone())
                    })
                    .unwrap_or_else(|| workspace_root.clone());
                let key = ServerKey::new(host_id, spec.id.clone(), root);
                let (state, progress, display_name) = if !host_supported {
                    (ServerEntryState::Unsupported, None, spec.display_name)
                } else if !active {
                    (ServerEntryState::Off, None, spec.display_name)
                } else if let Some(server) = store.and_then(|s| s.servers.get(&key)) {
                    let st = match server.phase {
                        Phase::Resolving | Phase::Starting | Phase::Stopping => {
                            ServerEntryState::Starting
                        }
                        Phase::Running => ServerEntryState::Running,
                        Phase::Dead => ServerEntryState::Down,
                    };
                    let prog = server.progress.values().next().cloned();
                    (st, prog, server.label.clone())
                } else if store.is_some_and(|s| s.missing.contains_key(&(host_id, spec.id.clone())))
                {
                    (ServerEntryState::Missing, None, spec.display_name)
                } else {
                    (ServerEntryState::Starting, None, spec.display_name)
                };
                ServerStatusEntry {
                    key,
                    server_id: spec.id,
                    display_name,
                    state,
                    progress,
                }
            })
            .collect();

        Some(WorkspaceLspSnapshot {
            host_id,
            host_key,
            workspace_root,
            mode,
            workspace_opted_in,
            active,
            host_supported,
            errors,
            warnings,
            servers: server_entries,
        })
    }

    pub fn status(host_id: HostId, path: &Path, language: &str, cx: &App) -> Option<LspStatus> {
        let snap = Self::workspace_snapshot(host_id, path, language, cx)?;
        if !snap.host_supported {
            return Some(LspStatus::Unsupported);
        }
        if !snap.active {
            return Some(LspStatus::Off);
        }
        if let Some(running) = snap
            .servers
            .iter()
            .find(|s| s.state == ServerEntryState::Running)
        {
            return Some(LspStatus::Running {
                name: running.display_name.clone(),
                errors: snap.errors,
                warnings: snap.warnings,
            });
        }
        if let Some(starting) = snap
            .servers
            .iter()
            .find(|s| s.state == ServerEntryState::Starting)
        {
            return Some(LspStatus::Starting(starting.display_name.clone()));
        }
        if let Some(down) = snap
            .servers
            .iter()
            .find(|s| s.state == ServerEntryState::Down)
        {
            return Some(LspStatus::Down(down.display_name.clone()));
        }
        snap.servers
            .iter()
            .find(|s| s.state == ServerEntryState::Missing)
            .map(|m| LspStatus::Missing(m.display_name.clone()))
    }

    /// Byte ranges currently marked by diagnostic gutter decorations for
    /// `(host_id, path)`. Empty when no diagnostics are active.
    pub fn gutter_decoration_ranges(
        host_id: HostId,
        path: &Path,
        cx: &App,
    ) -> Vec<std::ops::Range<usize>> {
        let Some(store) = cx.try_global::<LspStore>() else {
            return Vec::new();
        };
        let key = DocKey::new(host_id, path.to_path_buf());
        store
            .docs
            .get(&key)
            .and_then(|doc| doc.gutter_decorations.as_ref())
            .map(|col| col.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Every open document's merged diagnostics, for the editor's Problems list:
    /// in editor columns where the text the server saw is known, its own
    /// otherwise. Each diagnostic carries its originating server's `source`.
    pub fn diagnostics_snapshot(cx: &App) -> Vec<(PathBuf, Vec<lsp_types::Diagnostic>)> {
        let Some(store) = cx.try_global::<LspStore>() else {
            return Vec::new();
        };
        store
            .docs
            .iter()
            .filter(|(_, doc)| {
                doc.diagnostics_by_server
                    .values()
                    .any(|(_, diags)| !diags.is_empty())
            })
            .map(|(key, doc)| {
                let diagnostics = match doc.sent.as_ref() {
                    Some(text) => doc.all_editor_diagnostics(text),
                    None => doc
                        .diagnostics_by_server
                        .values()
                        .flat_map(|(_, d)| d.iter().cloned())
                        .collect(),
                };
                (key.path.clone(), diagnostics)
            })
            .collect()
    }

    /// The first running server behind `(host_id, path)` (primary order),
    /// with any edit still waiting sent first.
    pub fn context(
        host_id: HostId,
        path: &Path,
        requester: BufferId,
        sync: Freshen<'_>,
        window: Option<AnyWindowHandle>,
        cx: &mut App,
    ) -> Option<DocContext> {
        cx.try_global::<LspStore>()?;
        Self::update(cx, |store, _| {
            store.context_for(
                &DocKey::new(host_id, path.to_path_buf()),
                requester,
                None,
                sync,
                window,
            )
        })
    }

    /// Route a primary capability request to the first capable running server
    /// attached to `(host_id, path)`, honoring `LspLanguageConfig::formatter`
    /// when `cap == LspCapability::Formatting`.
    pub fn context_for_capability(
        host_id: HostId,
        path: &Path,
        requester: BufferId,
        cap: LspCapability,
        sync: Freshen<'_>,
        window: Option<AnyWindowHandle>,
        cx: &mut App,
    ) -> Option<DocContext> {
        cx.try_global::<LspStore>()?;
        Self::update(cx, |store, _| {
            store.context_for(
                &DocKey::new(host_id, path.to_path_buf()),
                requester,
                Some(cap),
                sync,
                window,
            )
        })
    }

    /// All running servers attached to `(host_id, path)` that advertise `cap`,
    /// in configured order — used for multi-server aggregation (`codeAction`,
    /// `workspace/symbol`).
    pub fn contexts_for_capability(
        host_id: HostId,
        path: &Path,
        requester: BufferId,
        cap: LspCapability,
        sync: Freshen<'_>,
        window: Option<AnyWindowHandle>,
        cx: &mut App,
    ) -> Vec<DocContext> {
        if cx.try_global::<LspStore>().is_none() {
            return Vec::new();
        }
        Self::update(cx, |store, _| {
            store.contexts_for(
                &DocKey::new(host_id, path.to_path_buf()),
                requester,
                Some(cap),
                sync,
                window,
            )
        })
    }

    /// Look up a specific attached server by `server_id` (e.g. when performing
    /// a code action previously produced by that server).
    pub fn context_for_server(
        host_id: HostId,
        path: &Path,
        requester: BufferId,
        server_id: &str,
        sync: Freshen<'_>,
        window: Option<AnyWindowHandle>,
        cx: &mut App,
    ) -> Option<DocContext> {
        cx.try_global::<LspStore>()?;
        let doc_key = DocKey::new(host_id, path.to_path_buf());
        Self::update(cx, |store, _| {
            if store.docs.get(&doc_key)?.owner_id != requester {
                return None;
            }
            match sync {
                Freshen::Text(text) => store.flush_text(&doc_key, text),
                Freshen::Skip => {}
            }
            let doc = store.docs.get_mut(&doc_key)?;
            if window.is_some() {
                doc.window = window;
            }
            let key = doc
                .servers
                .iter()
                .find(|k| k.server_id == server_id)?
                .clone();
            store.build_doc_context(&doc_key, &key)
        })
    }

    fn context_for(
        &mut self,
        doc_key: &DocKey,
        requester: BufferId,
        cap: Option<LspCapability>,
        sync: Freshen<'_>,
        window: Option<AnyWindowHandle>,
    ) -> Option<DocContext> {
        if self.docs.get(doc_key)?.owner_id != requester {
            return None;
        }
        match sync {
            Freshen::Text(text) => self.flush_text(doc_key, text),
            Freshen::Skip => {}
        }
        let doc = self.docs.get_mut(doc_key)?;
        if window.is_some() {
            doc.window = window;
        }
        let server_keys = doc.servers.clone();
        let formatter_override = doc.formatter_server_id.clone();

        // Explicit formatter preference takes priority for formatting.
        if cap == Some(LspCapability::Formatting)
            && let Some(fmt_id) = formatter_override.as_deref()
            && let Some(key) = server_keys.iter().find(|k| k.server_id == fmt_id)
            && let Some(server) = self.servers.get(key)
            && server.phase == Phase::Running
            && server_supports_capability(&server.caps, LspCapability::Formatting)
        {
            return self.build_doc_context(doc_key, key);
        }

        for key in &server_keys {
            let Some(server) = self.servers.get(key) else {
                continue;
            };
            if server.phase != Phase::Running {
                continue;
            }
            if let Some(c) = cap
                && !server_supports_capability(&server.caps, c)
            {
                continue;
            }
            if let Some(ctx) = self.build_doc_context(doc_key, key) {
                return Some(ctx);
            }
        }
        None
    }

    fn contexts_for(
        &mut self,
        doc_key: &DocKey,
        requester: BufferId,
        cap: Option<LspCapability>,
        sync: Freshen<'_>,
        window: Option<AnyWindowHandle>,
    ) -> Vec<DocContext> {
        if !self
            .docs
            .get(doc_key)
            .is_some_and(|d| d.owner_id == requester)
        {
            return Vec::new();
        }
        match sync {
            Freshen::Text(text) => self.flush_text(doc_key, text),
            Freshen::Skip => {}
        }
        let Some(doc) = self.docs.get_mut(doc_key) else {
            return Vec::new();
        };
        if window.is_some() {
            doc.window = window;
        }
        let server_keys = doc.servers.clone();
        let mut out = Vec::new();
        for key in &server_keys {
            let Some(server) = self.servers.get(key) else {
                continue;
            };
            if server.phase != Phase::Running {
                continue;
            }
            if let Some(c) = cap
                && !server_supports_capability(&server.caps, c)
            {
                continue;
            }
            if let Some(ctx) = self.build_doc_context(doc_key, key) {
                out.push(ctx);
            }
        }
        out
    }

    fn build_doc_context(&self, doc_key: &DocKey, key: &ServerKey) -> Option<DocContext> {
        let doc = self.docs.get(doc_key)?;
        let server = self.servers.get(key)?;
        if server.phase != Phase::Running {
            return None;
        }
        Some(DocContext {
            host: doc.host.clone(),
            server_id: key.server_id.clone(),
            server_name: server.label.clone(),
            client: server.client.clone()?,
            uri: doc.uri.clone(),
            encoding: server.encoding,
            caps: server.caps.clone(),
            diagnostics: doc.diagnostics_for_server(&key.server_id),
            root: key.root.clone(),
            version: doc.version,
            semantic_tokens_epoch: self.semantic_tokens_epoch,
        })
    }

    /// Trigger characters for completion in `(host_id, path)` from the primary
    /// completion-capable server.
    pub fn completion_triggers(host_id: HostId, path: &Path, cx: &App) -> Vec<String> {
        let Some(store) = cx.try_global::<LspStore>() else {
            return Vec::new();
        };
        let doc_key = DocKey::new(host_id, path.to_path_buf());
        let Some(doc) = store.docs.get(&doc_key) else {
            return Vec::new();
        };
        doc.servers
            .iter()
            .filter_map(|k| store.servers.get(k))
            .find(|s| s.phase == Phase::Running && s.caps.completion_provider.is_some())
            .and_then(|s| s.caps.completion_provider.as_ref())
            .and_then(|c| c.trigger_characters.clone())
            .unwrap_or_default()
    }

    // ---- Documents ----

    fn open_doc(&mut self, app_id: EntityId, buffer: LspBuffer, cx: &mut App) {
        let cfg = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let specs = servers::effective_servers_for_language(buffer.language.as_ref(), &cfg);
        if specs.is_empty() {
            return;
        }
        let Some(uri) = path_to_uri_for_host(&buffer.path, buffer.host.separator()) else {
            return;
        };
        let doc_key = DocKey::new(buffer.host.id(), buffer.path.clone());
        let formatter_server_id = cfg
            .lsp_languages
            .get(buffer.language.as_ref())
            .and_then(|l| l.formatter.clone());
        let text = buffer.input.read(cx).text().clone();
        let initial_cursor = buffer.input.read(cx).cursor();
        let highlights = buffer.input.update(cx, |state, cx| {
            state.create_range_decorations_collection(Vec::new(), cx)
        });
        let host = buffer.host.clone();
        let host_id = host.id();
        let host_key = default_host_key(host_id);
        let owner_id = buffer.id;
        let observe_path = buffer.path.clone();
        let cursor_observe = cx.observe(&buffer.input, move |input, cx| {
            let cursor = input.read(cx).cursor();
            LspStore::cursor_moved(owner_id, host_id, &observe_path, cursor, cx);
        });
        let doc = Doc {
            host: host.clone(),
            host_key,
            uri,
            language_id: servers::language_id(&buffer.path, buffer.language.as_ref()),
            workspace_root: None,
            host_supported: true,
            discovered_servers: Vec::new(),
            servers: Vec::new(),
            formatter_server_id,
            version: 0,
            owner: buffer.input.downgrade(),
            popups: buffer.popups.downgrade(),
            owner_id,
            app_id,
            app: buffer.app.clone(),
            window: None,
            sent: Some(text),
            dirty: false,
            change_seq: 0,
            symbols_seq: 0,
            highlights: Some(highlights),
            last_cursor: Some(initial_cursor),
            highlight_seq: 0,
            _cursor_observe: Some(cursor_observe),
            diagnostics_by_server: HashMap::new(),
            problems: (0, 0),
            gutter_decorations: None,
        };
        self.docs.insert(doc_key.clone(), doc);
        providers::install(
            buffer.id,
            host.id(),
            &buffer.input,
            &buffer.popups,
            &buffer.path,
            buffer.app.clone(),
            cx,
        );

        // Off-UI-thread root discovery & host capability check.
        let path = buffer.path.clone();
        let home = if host.id().is_local() {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
        } else {
            None
        };
        cx.spawn(async move |cx| {
            let outcome = cx
                .background_spawn(async move {
                    if !host.supports_lsp_process() {
                        return DiscoveryOutcome::Unsupported;
                    }
                    let mut server_roots = Vec::with_capacity(specs.len());
                    for spec in specs {
                        let root = servers::find_root_on_host(
                            host.as_ref(),
                            &path,
                            &spec,
                            home.as_deref(),
                        );
                        server_roots.push((spec, root));
                    }
                    let workspace_root = server_roots
                        .first()
                        .map(|(_, r)| r.clone())
                        .unwrap_or_else(|| {
                            servers::host_parent(&path, host.separator())
                                .unwrap_or_else(|| path.clone())
                        });
                    DiscoveryOutcome::Ready {
                        workspace_root,
                        server_roots,
                    }
                })
                .await;
            cx.update(|cx| {
                LspStore::update(cx, |store, cx| {
                    store.finish_discovery(&doc_key, owner_id, outcome, cx)
                })
            });
        })
        .detach();
    }

    fn finish_discovery(
        &mut self,
        doc_key: &DocKey,
        owner_id: BufferId,
        outcome: DiscoveryOutcome,
        cx: &mut App,
    ) {
        let Some(doc) = self
            .docs
            .get_mut(doc_key)
            .filter(|d| d.owner_id == owner_id)
        else {
            return;
        };
        match outcome {
            DiscoveryOutcome::Unsupported => {
                doc.host_supported = false;
                let owner = doc.owner.upgrade();
                let app = doc.app.clone();
                if let Some(input) = owner {
                    input.update(cx, |_, cx| cx.notify());
                }
                cx.defer(move |cx| {
                    let _ = app.update(cx, |_, cx| cx.notify());
                });
            }
            DiscoveryOutcome::Ready {
                workspace_root,
                server_roots,
            } => {
                doc.host_supported = true;
                doc.workspace_root = Some(workspace_root.clone());
                doc.discovered_servers = server_roots;
                let host_id = doc.host.id();
                let host_key = doc.host_key.clone();
                let cfg = cx
                    .try_global::<lyrel_ui_base::config::Config>()
                    .map(|c| c.0.clone())
                    .unwrap_or_default();
                let active = should_activate_workspace(host_id, &host_key, &workspace_root, &cfg);
                if active {
                    self.attach_doc_servers(doc_key, cx);
                } else {
                    let owner = self.docs.get(doc_key).and_then(|d| d.owner.upgrade());
                    let app = self.docs.get(doc_key).map(|d| d.app.clone());
                    if let Some(input) = owner {
                        input.update(cx, |_, cx| cx.notify());
                    }
                    if let Some(app) = app {
                        cx.defer(move |cx| {
                            let _ = app.update(cx, |_, cx| cx.notify());
                        });
                    }
                }
            }
        }
    }

    fn attach_doc_servers(&mut self, doc_key: &DocKey, cx: &mut App) {
        let Some((host, discovered, text)) = self.docs.get(doc_key).and_then(|d| {
            let text = d
                .owner
                .upgrade()
                .map(|input| input.read(cx).text().clone())
                .or_else(|| d.sent.clone())?;
            Some((d.host.clone(), d.discovered_servers.clone(), text))
        }) else {
            return;
        };
        if discovered.is_empty() {
            return;
        }
        let mut attached_keys = Vec::with_capacity(discovered.len());
        for (spec, root) in discovered {
            let key = ServerKey::new(host.id(), spec.id.clone(), root);
            attached_keys.push(key.clone());
            self.ensure_server_started(key, spec, host.clone(), false, false, cx);
        }
        if let Some(doc) = self.docs.get_mut(doc_key) {
            doc.servers = attached_keys.clone();
            doc.version = 0;
            doc.dirty = false;
            doc.sent = Some(text.clone());
        }
        for key in &attached_keys {
            if let Some(server) = self.servers.get_mut(key) {
                // A file attaching cancels a pending idle shutdown.
                server.idle_seq += 1;
                if let Some(client) = &server.client
                    && let Some(doc) = self.docs.get(doc_key)
                {
                    send_did_open(client, doc, &text);
                }
            }
        }
        self.refresh_symbols(doc_key, cx);
    }

    fn detach_doc_servers(&mut self, doc_key: &DocKey, stop_now: bool, cx: &mut App) {
        let Some((uri, server_keys, owner, app, owner_id, gutter_decorations, highlights)) =
            self.docs.get_mut(doc_key).map(|d| {
                let keys = std::mem::take(&mut d.servers);
                d.diagnostics_by_server.clear();
                d.problems = (0, 0);
                d.highlight_seq = d.highlight_seq.wrapping_add(1);
                (
                    d.uri.clone(),
                    keys,
                    d.owner.upgrade(),
                    d.app.clone(),
                    d.owner_id,
                    d.gutter_decorations.take(),
                    d.highlights.clone(),
                )
            })
        else {
            return;
        };
        if let Some(col) = gutter_decorations {
            col.dispose(cx);
        }
        if let Some(highlights) = highlights {
            highlights.clear(cx);
        }
        if let Some(input) = owner {
            clear_diagnostics(&input, cx);
        }
        cx.defer(move |cx| {
            let _ = app.update(cx, |editor, cx| {
                editor.set_document_symbols(owner_id, None, cx);
                cx.notify();
            });
        });
        for key in server_keys {
            self.notify_server_doc_closed(&key, &uri, stop_now, cx);
        }
    }

    fn notify_server_doc_closed(
        &mut self,
        key: &ServerKey,
        uri: &Uri,
        stop_now: bool,
        cx: &mut App,
    ) {
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        if let Some(client) = &server.client {
            client.notify::<lsp_types::notification::DidCloseTextDocument>(
                lsp_types::DidCloseTextDocumentParams {
                    text_document: lsp_types::TextDocumentIdentifier::new(uri.clone()),
                },
            );
        }
        if self.docs.values().any(|d| d.servers.contains(key)) {
            return;
        }
        if stop_now {
            self.shutdown_server(key, cx);
            return;
        }
        let idle_secs = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .and_then(|c| c.lsp_idle_shutdown_secs);
        let Some(secs) = idle_secs else {
            return;
        };
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        server.idle_seq += 1;
        let seq = server.idle_seq;
        let generation = server.generation;
        let key = key.clone();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_secs(secs))
                .await;
            cx.update(|cx| {
                let Some(store) = try_store_mut(cx) else {
                    return;
                };
                let still_idle = store
                    .servers
                    .get(&key)
                    .is_some_and(|s| s.idle_seq == seq && s.generation == generation)
                    && !store.docs.values().any(|d| d.servers.contains(&key));
                if still_idle {
                    LspStore::update(cx, |store, cx| store.shutdown_server(&key, cx));
                }
            });
        })
        .detach();
    }

    fn close_doc(&mut self, doc_key: &DocKey, cx: &mut App) {
        let Some(doc) = self.docs.remove(doc_key) else {
            return;
        };
        if let Some(col) = doc.gutter_decorations {
            col.dispose(cx);
        }
        if let Some(highlights) = doc.highlights {
            highlights.dispose(cx);
        }
        if let Some(popups) = doc.popups.upgrade() {
            popups.update(cx, |popups, cx| popups.set_provider(None, cx));
        }
        if let Some(input) = doc.owner.upgrade() {
            providers::uninstall(&input, cx);
            clear_diagnostics(&input, cx);
        }
        let (app, buffer) = (doc.app.clone(), doc.owner_id);
        cx.defer(move |cx| {
            let _ = app.update(cx, |editor, cx| {
                editor.set_document_symbols(buffer, None, cx)
            });
        });
        for key in doc.servers {
            self.notify_server_doc_closed(&key, &doc.uri, false, cx);
        }
    }

    fn close_all(&mut self, cx: &mut App) {
        let keys: Vec<DocKey> = self.docs.keys().cloned().collect();
        for key in keys {
            self.close_doc(&key, cx);
        }
        let server_keys: Vec<ServerKey> = self.servers.keys().cloned().collect();
        for key in server_keys {
            self.shutdown_server(&key, cx);
        }
    }

    fn flush_from_owner(&mut self, doc_key: &DocKey, cx: &mut App) {
        let Some(text) = self
            .docs
            .get(doc_key)
            .and_then(|d| d.owner.upgrade())
            .map(|input| input.read(cx).text().clone())
        else {
            return;
        };
        self.flush_text(doc_key, &text);
    }

    /// Sends `text` as the document's new content to all attached servers.
    fn flush_text(&mut self, doc_key: &DocKey, text: &Rope) {
        let Some(doc) = self.docs.get_mut(doc_key) else {
            return;
        };
        doc.dirty = false;
        if doc.sent.as_ref() == Some(text) {
            return;
        }
        doc.version += 1;
        doc.sent = Some(text.clone());
        let uri = doc.uri.clone();
        let version = doc.version;
        let server_keys = doc.servers.clone();
        let text_str = text.to_string();
        for key in server_keys {
            let Some(server) = self.servers.get(&key) else {
                continue;
            };
            let wants_changes = !matches!(
                &server.caps.text_document_sync,
                Some(lsp_types::TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::NONE
                ))
            );
            let (Some(client), true) = (&server.client, wants_changes) else {
                continue;
            };
            client.notify::<lsp_types::notification::DidChangeTextDocument>(
                lsp_types::DidChangeTextDocumentParams {
                    text_document: lsp_types::VersionedTextDocumentIdentifier::new(
                        uri.clone(),
                        version,
                    ),
                    content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                        range: None,
                        range_length: None,
                        text: text_str.clone(),
                    }],
                },
            );
        }
    }

    /// Asks the primary document-symbol-capable server for the document's
    /// outline, and hands it to the editor if the text has not moved on.
    fn refresh_symbols(&mut self, doc_key: &DocKey, cx: &mut App) {
        let Some(doc) = self.docs.get_mut(doc_key) else {
            return;
        };
        let chosen = doc.servers.iter().find_map(|key| {
            let server = self.servers.get(key)?;
            if server.phase == Phase::Running
                && server_supports_capability(&server.caps, LspCapability::DocumentSymbol)
            {
                Some((server.client.clone()?, server.encoding))
            } else {
                None
            }
        });
        let (Some((client, encoding)), Some(text)) = (chosen, doc.sent.clone()) else {
            return;
        };
        doc.symbols_seq += 1;
        let (seq, version) = (doc.symbols_seq, doc.version);
        let (app, buffer) = (doc.app.clone(), doc.owner_id);
        let request = client.request::<lsp_types::request::DocumentSymbolRequest>(
            lsp_types::DocumentSymbolParams {
                text_document: lsp_types::TextDocumentIdentifier::new(doc.uri.clone()),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            },
        );
        let doc_key = doc_key.clone();
        cx.spawn(async move |cx| {
            let response = match request.await {
                Ok(Some(response)) => response,
                Ok(None) => return,
                Err(e) => {
                    log::debug!("lsp: documentSymbol: {e:#}");
                    return;
                }
            };
            let outline = symbols::outline(response, &text, encoding);
            cx.update(|cx| {
                let current = cx
                    .try_global::<LspStore>()
                    .and_then(|s| s.docs.get(&doc_key))
                    .is_some_and(|d| d.symbols_seq == seq && d.version == version && !d.dirty);
                if current {
                    let outline = (!outline.is_empty()).then_some(outline);
                    let _ = app.update(cx, |editor, cx| {
                        editor.set_document_symbols(buffer, outline, cx)
                    });
                }
            });
        })
        .detach();
    }

    /// Called whenever the owning buffer's `EditorState` notifies; debounces
    /// `textDocument/documentHighlight` when the cursor moved.
    fn cursor_moved(owner_id: BufferId, host_id: HostId, path: &Path, cursor: usize, cx: &mut App) {
        if cx.try_global::<LspStore>().is_none() {
            return;
        }
        let doc_key = DocKey::new(host_id, path.to_path_buf());
        Self::update(cx, |store, cx| {
            let Some(doc) = store
                .docs
                .get_mut(&doc_key)
                .filter(|d| d.owner_id == owner_id)
            else {
                return;
            };
            if doc.last_cursor == Some(cursor) {
                return;
            }
            doc.last_cursor = Some(cursor);
            store.schedule_document_highlight(&doc_key, cx);
        });
    }

    /// Debounces `textDocument/documentHighlight` for the symbol under the
    /// cursor and updates the document's [`RangeDecorationCollection`].
    fn schedule_document_highlight(&mut self, doc_key: &DocKey, cx: &mut App) {
        let Some((owner_id, Some(highlights), has_provider, seq)) =
            self.docs.get_mut(doc_key).map(|d| {
                d.highlight_seq = d.highlight_seq.wrapping_add(1);
                let has_provider = d.servers.iter().any(|k| {
                    self.servers.get(k).is_some_and(|s| {
                        s.phase == Phase::Running
                            && server_supports_capability(&s.caps, LspCapability::DocumentHighlight)
                    })
                });
                (
                    d.owner_id,
                    d.highlights.clone(),
                    has_provider,
                    d.highlight_seq,
                )
            })
        else {
            return;
        };
        if !has_provider {
            highlights.clear(cx);
            return;
        }
        let doc_key = doc_key.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(HIGHLIGHT_DEBOUNCE).await;
            let req = cx.update(|cx| {
                let (input, text, cursor) = {
                    let store = cx.try_global::<LspStore>()?;
                    let doc = store.docs.get(&doc_key)?;
                    if doc.highlight_seq != seq || doc.owner_id != owner_id {
                        return None;
                    }
                    let input = doc.owner.upgrade()?;
                    let state = input.read(cx);
                    (input.clone(), state.text().clone(), state.cursor())
                };
                let ctx = LspStore::context_for_capability(
                    doc_key.host,
                    &doc_key.path,
                    owner_id,
                    LspCapability::DocumentHighlight,
                    Freshen::Text(&text),
                    None,
                    cx,
                )?;
                let params = lsp_types::DocumentHighlightParams {
                    text_document_position_params: lsp_types::TextDocumentPositionParams::new(
                        lsp_types::TextDocumentIdentifier::new(ctx.uri.clone()),
                        convert::offset_to_lsp(&text, cursor, ctx.encoding),
                    ),
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                };
                let future = ctx
                    .client
                    .request::<lsp_types::request::DocumentHighlightRequest>(params);
                Some((input, text, ctx.encoding, future))
            });
            let Some((input, text, encoding, future)) = req else {
                return;
            };
            let result = future.await;
            cx.update(|cx| {
                let still_current = cx
                    .try_global::<LspStore>()
                    .and_then(|s| s.docs.get(&doc_key))
                    .is_some_and(|d| d.highlight_seq == seq && d.owner_id == owner_id)
                    && *input.read(cx).text() == text;
                if !still_current {
                    return;
                }
                match result {
                    Ok(Some(items)) if !items.is_empty() => {
                        let accent = cx.theme().accent;
                        let decorations: Vec<RangeDecoration> = items
                            .into_iter()
                            .filter_map(|item| {
                                let start =
                                    convert::lsp_to_offset(&text, item.range.start, encoding);
                                let end = convert::lsp_to_offset(&text, item.range.end, encoding);
                                if start >= end {
                                    return None;
                                }
                                let color = match item.kind {
                                    Some(lsp_types::DocumentHighlightKind::WRITE) => {
                                        accent.opacity(0.26)
                                    }
                                    _ => accent.opacity(0.15),
                                };
                                Some(
                                    RangeDecoration::new(start..end)
                                        .with_style(RangeDecorationStyle::Fill)
                                        .with_color(color),
                                )
                            })
                            .collect();
                        highlights.set(decorations, cx);
                    }
                    _ => {
                        highlights.clear(cx);
                    }
                }
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub fn document_highlight_ranges(
        host_id: HostId,
        path: &Path,
        cx: &App,
    ) -> Vec<std::ops::Range<usize>> {
        let Some(store) = cx.try_global::<LspStore>() else {
            return Vec::new();
        };
        let doc_key = DocKey::new(host_id, path.to_path_buf());
        store
            .docs
            .get(&doc_key)
            .and_then(|d| d.highlights.as_ref())
            .map(|h| h.get_ranges(cx))
            .unwrap_or_default()
    }

    // ---- Servers ----

    fn ensure_server_started(
        &mut self,
        key: ServerKey,
        spec: EffectiveServerSpec,
        host: SharedHost,
        replace_existing: bool,
        reset_crashes: bool,
        cx: &mut App,
    ) {
        if !replace_existing {
            if let Some(existing) = self.servers.get(&key)
                && matches!(
                    existing.phase,
                    Phase::Resolving | Phase::Starting | Phase::Running | Phase::Dead
                )
            {
                return;
            }
            if self
                .missing
                .get(&(key.host, key.server_id.clone()))
                .is_some_and(|at| at.elapsed() < MISSING_RECHECK)
            {
                return;
            }
        }
        self.next_generation += 1;
        let generation = self.next_generation;
        let crashes = if reset_crashes {
            Vec::new()
        } else {
            self.servers
                .get(&key)
                .map(|s| s.crashes.clone())
                .unwrap_or_default()
        };
        let label = spec.display_name.clone();
        let spawn_spec = spec.clone();
        let spawn_host = host.clone();
        let spawn_key = key.clone();
        let spawn_root = key.root.clone();
        let spawn_task = cx.spawn(async move |cx| {
            let outcome = cx
                .background_spawn(async move {
                    let program = match servers::resolve_on_host(spawn_host.as_ref(), &spawn_spec) {
                        Ok(Some(p)) => p,
                        Ok(None) => return SpawnOutcome::Missing,
                        Err(e) => return SpawnOutcome::Failed(e.to_string()),
                    };
                    let mut stdio_spec =
                        StdioProcessSpec::new(program.to_string_lossy().into_owned())
                            .args(spawn_spec.args.clone())
                            .cwd(spawn_root);
                    for (k, v) in &spawn_spec.env {
                        stdio_spec = stdio_spec.env(k.clone(), v.clone());
                    }
                    match spawn_host.spawn_stdio(stdio_spec) {
                        Ok(handle) => SpawnOutcome::Started {
                            label: spawn_spec.display_name.clone(),
                            handle,
                        },
                        Err(e) => SpawnOutcome::Failed(e.to_string()),
                    }
                })
                .await;
            cx.update(|cx| {
                LspStore::update(cx, |store, cx| {
                    store.finish_spawn(&spawn_key, generation, outcome, cx)
                })
            });
        });

        self.servers.insert(
            key,
            Server {
                spec,
                host,
                label,
                generation,
                phase: Phase::Resolving,
                client: None,
                caps: Rc::new(ServerCapabilities::default()),
                encoding: Encoding::Utf16,
                crashes,
                idle_seq: 0,
                progress: BTreeMap::new(),
                _tasks: vec![spawn_task],
            },
        );
    }

    fn finish_spawn(
        &mut self,
        key: &ServerKey,
        generation: u64,
        outcome: SpawnOutcome,
        cx: &mut App,
    ) {
        let Some(server) = self
            .servers
            .get_mut(key)
            .filter(|s| s.generation == generation && s.phase == Phase::Resolving)
        else {
            return;
        };
        let (label, handle) = match outcome {
            SpawnOutcome::Missing => {
                self.missing
                    .insert((key.host, key.server_id.clone()), Instant::now());
                self.servers.remove(key);
                self.notify_docs_of(key, cx);
                return;
            }
            SpawnOutcome::Failed(err) => {
                log::warn!("lsp: could not start {}: {err}", server.label);
                self.missing
                    .insert((key.host, key.server_id.clone()), Instant::now());
                self.servers.remove(key);
                self.notify_docs_of(key, cx);
                return;
            }
            SpawnOutcome::Started { label, handle } => (label, handle),
        };
        self.missing.remove(&(key.host, key.server_id.clone()));

        let (client, events) = match LspClient::from_stdio_handle(&label, handle) {
            Ok(started) => started,
            Err(e) => {
                log::warn!("lsp: could not wire stdio streams for {label}: {e:#}");
                self.servers.remove(key);
                self.notify_docs_of(key, cx);
                return;
            }
        };
        log::info!(
            "lsp: started {label} on {:?} for {}",
            key.host,
            key.root.display()
        );

        let sep = server.host.separator();
        let init = client.initialize(initialize_params(&key.root, sep, &server.spec));
        let init_task = {
            let key = key.clone();
            cx.spawn(async move |cx| {
                let result = init.await;
                cx.update(|cx| {
                    LspStore::update(cx, |store, cx| {
                        store.initialized(&key, generation, result, cx)
                    })
                });
            })
        };
        let events_task = {
            let key = key.clone();
            cx.spawn(async move |cx| {
                while let Ok(event) = events.recv().await {
                    let exited = matches!(event, ServerEvent::Exited);
                    cx.update(|cx| {
                        LspStore::update(cx, |store, cx| {
                            store.handle_event(&key, generation, event, cx)
                        })
                    });
                    if exited {
                        break;
                    }
                }
            })
        };

        // Queue `didOpen` for all docs attached to this server (held behind the
        // client's initialization gate until `initialized` is sent).
        let open_docs: Vec<(Uri, String, i32, Rope)> = self
            .docs
            .values()
            .filter(|d| d.servers.contains(key))
            .filter_map(|d| {
                let text = d
                    .owner
                    .upgrade()
                    .map(|input| input.read(cx).text().clone())
                    .or_else(|| d.sent.clone())?;
                Some((d.uri.clone(), d.language_id.to_owned(), d.version, text))
            })
            .collect();
        for (uri, language_id, version, text) in open_docs {
            client.notify::<lsp_types::notification::DidOpenTextDocument>(
                lsp_types::DidOpenTextDocumentParams {
                    text_document: lsp_types::TextDocumentItem::new(
                        uri,
                        language_id,
                        version,
                        text.to_string(),
                    ),
                },
            );
        }

        if let Some(server) = self.servers.get_mut(key) {
            server.label = label;
            server.phase = Phase::Starting;
            server.client = Some(client);
            server._tasks = vec![init_task, events_task];
        }
        self.notify_docs_of(key, cx);
    }

    fn initialized(
        &mut self,
        key: &ServerKey,
        generation: u64,
        result: anyhow::Result<Value>,
        cx: &mut App,
    ) {
        let Some(server) = self
            .servers
            .get_mut(key)
            .filter(|s| s.generation == generation && s.phase == Phase::Starting)
        else {
            return;
        };
        let Some(client) = server.client.clone() else {
            return;
        };
        let init = result.and_then(|v| {
            serde_json::from_value::<lsp_types::InitializeResult>(v).map_err(Into::into)
        });
        match init {
            Ok(init) => {
                server.encoding = Encoding::from_kind(init.capabilities.position_encoding.as_ref());
                server.caps = Rc::new(init.capabilities);
                server.phase = Phase::Running;
                client.finish_initialization();
                client.notify_raw(
                    "workspace/didChangeConfiguration",
                    json!({ "settings": server.spec.settings }),
                );
                log::info!("lsp: {} is ready", server.label);
                let doc_keys: Vec<DocKey> = self
                    .docs
                    .iter()
                    .filter(|(_, d)| d.servers.contains(key))
                    .map(|(k, _)| k.clone())
                    .collect();
                for doc_key in &doc_keys {
                    self.refresh_symbols(doc_key, cx);
                    self.schedule_document_highlight(doc_key, cx);
                }
                for doc_key in &doc_keys {
                    if let Some(input) = self.docs.get(doc_key).and_then(|d| d.owner.upgrade()) {
                        input.update(cx, |state, cx| state.refresh(cx));
                    }
                }
            }
            Err(e) => {
                log::warn!("lsp: {} failed to initialize: {e:#}", server.label);
                client.kill_async();
            }
        }
        self.notify_docs_of(key, cx);
    }

    fn handle_event(&mut self, key: &ServerKey, generation: u64, event: ServerEvent, cx: &mut App) {
        let Some((client, encoding, label, settings, host)) = self
            .servers
            .get(key)
            .filter(|s| s.generation == generation)
            .and_then(|s| {
                Some((
                    s.client.clone()?,
                    s.encoding,
                    s.label.clone(),
                    s.spec.settings.clone(),
                    s.host.clone(),
                ))
            })
        else {
            return;
        };
        match event {
            ServerEvent::Notification { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    if let Ok(params) =
                        serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(params)
                    {
                        self.publish_diagnostics(key, &label, params, encoding, cx);
                    }
                }
                "$/progress" => {
                    self.handle_progress(key, params, cx);
                }
                "window/showMessage" | "window/logMessage" => {
                    let message = params.get("message").and_then(Value::as_str).unwrap_or("");
                    let error = params.get("type").and_then(Value::as_i64) == Some(1);
                    if error {
                        log::warn!("lsp {label}: {message}");
                    } else {
                        log::debug!("lsp {label}: {message}");
                    }
                }
                _ => {}
            },
            ServerEvent::Request { id, method, params } => {
                let reply = match method.as_str() {
                    "workspace/configuration" => {
                        let items = params
                            .get("items")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .map(|item| {
                                        let section = item.get("section").and_then(Value::as_str);
                                        servers::configuration_item(&settings, section)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Ok(Value::Array(items))
                    }
                    "workspace/semanticTokens/refresh" => {
                        self.semantic_tokens_epoch = self.semantic_tokens_epoch.wrapping_add(1);
                        let inputs: Vec<Entity<EditorState>> = self
                            .docs
                            .values()
                            .filter(|d| d.servers.contains(key))
                            .filter_map(|d| d.owner.upgrade())
                            .collect();
                        for input in inputs {
                            input.update(cx, |state, cx| state.refresh(cx));
                        }
                        Ok(Value::Null)
                    }
                    "client/registerCapability"
                    | "client/unregisterCapability"
                    | "window/workDoneProgress/create"
                    | "window/showMessageRequest"
                    | "workspace/diagnostic/refresh"
                    | "workspace/inlayHint/refresh"
                    | "workspace/codeLens/refresh" => Ok(Value::Null),
                    "workspace/workspaceFolders" => Ok(json!([{
                        "uri": path_to_uri_for_host(&key.root, host.separator())
                            .map(|u| u.as_str().to_owned()),
                        "name": folder_name(&key.root),
                    }])),
                    "workspace/applyEdit" => {
                        match serde_json::from_value::<lsp_types::ApplyWorkspaceEditParams>(params)
                        {
                            Ok(params) => {
                                let per_file = workspace_edit_files(params.edit);
                                match self.stale_target(
                                    key.host,
                                    host.separator(),
                                    &per_file,
                                    None,
                                    cx,
                                ) {
                                    Some(path) => Ok(json!({
                                        "applied": false,
                                        "failureReason": format!(
                                            "{} changed since the server last saw it",
                                            path.display()
                                        ),
                                    })),
                                    None => {
                                        spawn_apply(host.clone(), per_file, encoding, cx);
                                        Ok(json!({ "applied": true }))
                                    }
                                }
                            }
                            Err(e) => {
                                Ok(json!({ "applied": false, "failureReason": e.to_string() }))
                            }
                        }
                    }
                    other => Err(ResponseError::method_not_found(other)),
                };
                client.respond(id, reply);
            }
            ServerEvent::Exited => self.server_exited(key, cx),
        }
    }

    fn handle_progress(&mut self, key: &ServerKey, params: Value, cx: &mut App) {
        let Some(token) = params.get("token").map(progress_token_string) else {
            return;
        };
        let Some(value) = params.get("value") else {
            return;
        };
        let Some(kind) = value.get("kind").and_then(Value::as_str) else {
            return;
        };
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        match kind {
            "begin" => {
                let title = value
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Working")
                    .to_owned();
                let message = value
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let percentage = value
                    .get("percentage")
                    .and_then(Value::as_u64)
                    .map(|p| p.min(100) as u32);
                server.progress.insert(
                    token,
                    ServerProgressInfo {
                        title,
                        message,
                        percentage,
                    },
                );
            }
            "report" => {
                if let Some(entry) = server.progress.get_mut(&token) {
                    if let Some(msg) = value.get("message").and_then(Value::as_str) {
                        entry.message = Some(msg.to_owned());
                    }
                    if let Some(pct) = value.get("percentage").and_then(Value::as_u64) {
                        entry.percentage = Some(pct.min(100) as u32);
                    }
                }
            }
            "end" => {
                server.progress.remove(&token);
            }
            _ => return,
        }
        self.notify_docs_of(key, cx);
    }

    fn publish_diagnostics(
        &mut self,
        key: &ServerKey,
        server_label: &str,
        mut params: lsp_types::PublishDiagnosticsParams,
        encoding: Encoding,
        cx: &mut App,
    ) {
        let sep = self
            .servers
            .get(key)
            .map(|s| s.host.separator())
            .unwrap_or(std::path::MAIN_SEPARATOR);
        let doc_key = self
            .docs
            .iter()
            .find(|(dk, d)| dk.host == key.host && d.uri == params.uri)
            .map(|(dk, _)| dk.clone())
            .or_else(|| {
                let p = uri_to_path_for_host(&params.uri, sep)?;
                let dk = DocKey::new(key.host, p);
                self.docs.contains_key(&dk).then_some(dk)
            });
        let Some(doc_key) = doc_key else {
            return;
        };
        let Some(doc) = self.docs.get_mut(&doc_key) else {
            return;
        };
        // Attribute every diagnostic to its originating server when the server
        // did not already provide a `source` label.
        for diag in &mut params.diagnostics {
            if diag.source.as_deref().is_none_or(str::is_empty) {
                diag.source = Some(server_label.to_owned());
            }
        }
        doc.diagnostics_by_server
            .insert(key.server_id.clone(), (encoding, params.diagnostics));
        doc.recompute_problems();

        let stale = doc.dirty || params.version.is_some_and(|v| v != doc.version);
        let Some(input) = doc.owner.upgrade() else {
            return;
        };
        let sent = doc.sent.clone();
        let all_buckets: Vec<(Encoding, Vec<lsp_types::Diagnostic>)> =
            doc.diagnostics_by_server.values().cloned().collect();
        let app = doc.app.clone();
        let existing_gutter = doc.gutter_decorations.clone();
        let gutter_colors = convert::DiagnosticGutterColors {
            error: cx.theme().danger,
            warning: cx.theme().warning,
            info: cx.theme().accent,
            hint: cx.theme().muted_foreground,
        };
        enum GutterAction {
            Unchanged,
            Create(GutterDecorationCollection),
            Update(Vec<gpui_kit::component::input::GutterDecoration>),
            Clear,
        }
        let gutter_action = input.update(cx, |state, cx| {
            let text = state.text().clone();
            let mut action = GutterAction::Unchanged;
            if !stale && sent.as_ref() == Some(&text) {
                let mut all_mapped = Vec::new();
                for (enc, diags) in &all_buckets {
                    all_mapped.extend(convert::diagnostics_to_editor(&text, diags, *enc));
                }
                if let Some(set) = state.diagnostics_mut() {
                    set.reset(&text);
                    set.extend(all_mapped.clone());
                }
                let decorations =
                    convert::diagnostic_gutter_decorations(&text, &all_mapped, gutter_colors);
                if decorations.is_empty() {
                    if existing_gutter.is_some() {
                        action = GutterAction::Clear;
                    }
                } else if existing_gutter.is_some() {
                    action = GutterAction::Update(decorations);
                } else {
                    let col = state.create_gutter_decorations_collection(decorations, cx);
                    action = GutterAction::Create(col);
                }
            }
            cx.notify();
            action
        });
        match gutter_action {
            GutterAction::Unchanged => {}
            GutterAction::Create(col) => {
                if let Some(doc) = self.docs.get_mut(&doc_key) {
                    doc.gutter_decorations = Some(col);
                }
            }
            GutterAction::Update(decorations) => {
                if let Some(col) = existing_gutter {
                    col.set(decorations, cx);
                }
            }
            GutterAction::Clear => {
                if let Some(doc) = self.docs.get_mut(&doc_key) {
                    doc.gutter_decorations = None;
                }
                if let Some(col) = existing_gutter {
                    col.dispose(cx);
                }
            }
        }
        cx.defer(move |cx| {
            let _ = app.update(cx, |_, cx| cx.notify());
        });
    }

    fn server_exited(&mut self, key: &ServerKey, cx: &mut App) {
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        server.progress.clear();
        if let Some(client) = server.client.take() {
            client.kill_async();
        }
        // Clear document highlights on any document that relied on this server.
        let affected_highlights: Vec<RangeDecorationCollection> = self
            .docs
            .values_mut()
            .filter(|d| d.servers.contains(key))
            .filter_map(|d| {
                d.highlight_seq = d.highlight_seq.wrapping_add(1);
                d.highlights.clone()
            })
            .collect();
        for collection in affected_highlights {
            collection.clear(cx);
        }
        if server.phase == Phase::Stopping {
            self.servers.remove(key);
            return;
        }
        if server.phase == Phase::Starting && server.crashes.is_empty() {
            log::info!("lsp: {} exited before initializing", server.label);
            self.missing
                .insert((key.host, key.server_id.clone()), Instant::now());
            self.servers.remove(key);
            self.notify_docs_of(key, cx);
            return;
        }
        let now = Instant::now();
        server
            .crashes
            .retain(|at| now.duration_since(*at) < CRASH_WINDOW);
        server.crashes.push(now);
        let has_docs = self.docs.values().any(|d| d.servers.contains(key));
        let server = self.servers.get_mut(key).expect("looked up above");
        log::warn!(
            "lsp: {} exited unexpectedly ({} time(s) recently)",
            server.label,
            server.crashes.len()
        );
        if !has_docs {
            self.servers.remove(key);
            return;
        }
        if server.crashes.len() >= MAX_CRASHES {
            server.phase = Phase::Dead;
            self.notify_docs_of(key, cx);
            return;
        }
        server.phase = Phase::Starting;
        let spec = server.spec.clone();
        let host = server.host.clone();
        let delay = Duration::from_secs(server.crashes.len() as u64);
        let key = key.clone();
        self.notify_docs_of(&key, cx);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| {
                LspStore::update(cx, |store, cx| {
                    if !store.docs.values().any(|d| d.servers.contains(&key)) {
                        store.servers.remove(&key);
                        return;
                    }
                    store.missing.remove(&(key.host, key.server_id.clone()));
                    store.ensure_server_started(key.clone(), spec, host, true, false, cx);
                })
            });
        })
        .detach();
    }

    fn shutdown_server(&mut self, key: &ServerKey, cx: &mut App) {
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        server.progress.clear();
        let Some(client) = server.client.clone() else {
            self.servers.remove(key);
            return;
        };
        server.phase = Phase::Stopping;
        log::info!(
            "lsp: shutting down {} on {:?} for {}",
            server.label,
            key.host,
            key.root.display()
        );
        let generation = server.generation;
        let key = key.clone();
        cx.spawn(async move |cx| {
            let executor = cx.background_executor().clone();
            let _ = client
                .request_raw_within("shutdown", Value::Null, Duration::from_secs(2))
                .await;
            client.notify_raw("exit", Value::Null);
            for _ in 0..20 {
                if client.reap_if_exited() {
                    break;
                }
                executor.timer(Duration::from_millis(50)).await;
            }
            client.kill_async();
            cx.update(|cx| {
                if let Some(store) = try_store_mut(cx)
                    && store
                        .servers
                        .get(&key)
                        .is_some_and(|s| s.generation == generation && s.phase == Phase::Stopping)
                {
                    store.servers.remove(&key);
                }
            });
        })
        .detach();
    }

    /// The app is quitting: every server is told to exit and terminated before
    /// lyrel exits.
    fn on_quit(cx: &mut App) -> impl std::future::Future<Output = ()> + use<> {
        let clients: Vec<Arc<LspClient>> = try_store_mut(cx)
            .map(|store| {
                store
                    .servers
                    .drain()
                    .filter_map(|(_, s)| s.client)
                    .collect()
            })
            .unwrap_or_default();
        for client in &clients {
            client.notify_raw("exit", Value::Null);
        }
        let executor = cx.background_executor().clone();
        async move {
            for _ in 0..3 {
                if clients.iter().all(|c| c.has_exited()) {
                    break;
                }
                executor.timer(Duration::from_millis(40)).await;
            }
            for client in &clients {
                client.kill_async();
            }
        }
    }

    fn notify_docs_of(&self, key: &ServerKey, cx: &mut App) {
        let mut apps: Vec<WeakEntity<crate::code_editor::EditorPanelState>> = Vec::new();
        let mut seen_apps: HashSet<EntityId> = HashSet::new();
        let inputs: Vec<Entity<EditorState>> = self
            .docs
            .values()
            .filter(|d| {
                d.servers.contains(key)
                    || (d.host.id() == key.host
                        && d.discovered_servers
                            .iter()
                            .any(|(s, r)| s.id == key.server_id && r == &key.root))
            })
            .filter_map(|d| {
                if seen_apps.insert(d.app_id) {
                    apps.push(d.app.clone());
                }
                d.owner.upgrade()
            })
            .collect();
        for input in inputs {
            input.update(cx, |_, cx| cx.notify());
        }
        if !apps.is_empty() {
            cx.defer(move |cx| {
                for app in apps {
                    let _ = app.update(cx, |_, cx| cx.notify());
                }
            });
        }
    }
}

fn progress_token_string(token: &Value) -> String {
    match token {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn send_did_open(client: &LspClient, doc: &Doc, text: &Rope) {
    client.notify::<lsp_types::notification::DidOpenTextDocument>(
        lsp_types::DidOpenTextDocumentParams {
            text_document: lsp_types::TextDocumentItem::new(
                doc.uri.clone(),
                doc.language_id.to_owned(),
                doc.version,
                text.to_string(),
            ),
        },
    );
}

fn clear_diagnostics(input: &Entity<EditorState>, cx: &mut App) {
    input.update(cx, |state, cx| {
        if let Some(set) = state.diagnostics_mut() {
            set.clear();
        }
        cx.notify();
    });
}

fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string())
}

/// What lyrel tells a server it can do.
fn initialize_params(root: &Path, separator: char, spec: &EffectiveServerSpec) -> Value {
    let uri = path_to_uri_for_host(root, separator).map(|u| u.as_str().to_owned());
    json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "lyrel", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": uri,
        "rootPath": root.display().to_string(),
        "workspaceFolders": [{ "uri": uri, "name": folder_name(root) }],
        "initializationOptions": spec.initialization_options,
        "capabilities": {
            "general": { "positionEncodings": ["utf-16"] },
            "workspace": {
                "applyEdit": true,
                "workspaceEdit": { "documentChanges": true },
                "configuration": true,
                "workspaceFolders": true,
                "semanticTokens": { "refreshSupport": true },
            },
            "textDocument": {
                "synchronization": { "didSave": true, "willSave": false, "dynamicRegistration": false },
                "completion": {
                    "completionItem": {
                        "snippetSupport": false,
                        "deprecatedSupport": true,
                        "tagSupport": { "valueSet": [1] },
                        "documentationFormat": ["markdown", "plaintext"],
                        "insertReplaceSupport": false,
                        "resolveSupport": {
                            "properties": ["documentation", "detail", "additionalTextEdits"],
                        },
                    },
                    "contextSupport": true,
                },
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "signatureHelp": {
                    "signatureInformation": {
                        "documentationFormat": ["markdown", "plaintext"],
                        "parameterInformation": { "labelOffsetSupport": true },
                        "activeParameterSupport": true,
                    },
                },
                "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                "definition": { "linkSupport": true },
                "typeDefinition": { "linkSupport": true },
                "implementation": { "linkSupport": true },
                "documentHighlight": { "dynamicRegistration": false },
                "colorProvider": { "dynamicRegistration": false },
                "semanticTokens": {
                    "dynamicRegistration": false,
                    "requests": {
                        "range": true,
                        "full": { "delta": false },
                    },
                    "tokenTypes": [
                        "namespace", "type", "class", "enum", "interface", "struct",
                        "typeParameter", "parameter", "variable", "property", "enumMember",
                        "event", "function", "method", "macro", "keyword", "modifier",
                        "comment", "string", "number", "regexp", "operator", "decorator",
                    ],
                    "tokenModifiers": [
                        "declaration", "definition", "readonly", "static", "deprecated",
                        "abstract", "async", "modification", "documentation", "defaultLibrary",
                    ],
                    "formats": ["relative"],
                    "overlappingTokenSupport": false,
                    "multilineTokenSupport": false,
                },
                "codeAction": {
                    "codeActionLiteralSupport": {
                        "codeActionKind": {
                            "valueSet": [
                                "", "quickfix", "refactor", "refactor.extract",
                                "refactor.inline", "refactor.rewrite", "source",
                                "source.organizeImports", "source.fixAll",
                            ],
                        },
                    },
                    "dataSupport": true,
                    "resolveSupport": { "properties": ["edit"] },
                },
                "formatting": { "dynamicRegistration": false },
                "rename": { "prepareSupport": true },
                "publishDiagnostics": { "versionSupport": true, "relatedInformation": true },
            },
            "window": { "workDoneProgress": true },
        },
    })
}

/// Applies a server's workspace edit on `host`: to the buffer holding a file
/// when one does, or via `host.read_file` / `host.write_file` off the UI
/// thread otherwise.
pub fn apply_workspace_edit(
    host: SharedHost,
    edit: lsp_types::WorkspaceEdit,
    encoding: Encoding,
    baseline: Option<HashMap<PathBuf, Rope>>,
    cx: &mut App,
) -> bool {
    let per_file = workspace_edit_files(edit);
    let stale = cx.try_global::<LspStore>().and_then(|store| {
        store.stale_target(
            host.id(),
            host.separator(),
            &per_file,
            baseline.as_ref(),
            cx,
        )
    });
    if let Some(path) = stale {
        log::info!(
            "lsp: not applying an edit: {} changed since it was asked for",
            path.display()
        );
        return false;
    }
    spawn_apply(host, per_file, encoding, cx);
    true
}

/// Whether every text in `now` is the one in `baseline`, for the files an
/// edit touches: the first that is not.
pub fn first_stale(
    targets: &[PathBuf],
    now: &HashMap<PathBuf, Rope>,
    baseline: &HashMap<PathBuf, Rope>,
) -> Option<PathBuf> {
    targets
        .iter()
        .find(|path| match (now.get(*path), baseline.get(*path)) {
            (Some(now), Some(then)) => now != then,
            (None, None) => false,
            _ => true,
        })
        .cloned()
}

impl LspStore {
    /// What every open document's buffer on `host_id` holds right now — the
    /// baseline a request that answers with edits is checked against.
    pub fn snapshot(host_id: HostId, cx: &App) -> HashMap<PathBuf, Rope> {
        let Some(store) = cx.try_global::<LspStore>() else {
            return HashMap::new();
        };
        store
            .docs
            .iter()
            .filter(|(k, _)| k.host == host_id)
            .filter_map(|(key, doc)| {
                Some((
                    key.path.clone(),
                    doc.owner.upgrade()?.read(cx).text().clone(),
                ))
            })
            .collect()
    }

    fn stale_target(
        &self,
        host_id: HostId,
        separator: char,
        per_file: &[(Uri, Vec<lsp_types::TextEdit>)],
        baseline: Option<&HashMap<PathBuf, Rope>>,
        cx: &App,
    ) -> Option<PathBuf> {
        let targets: Vec<PathBuf> = per_file
            .iter()
            .filter_map(|(u, _)| uri_to_path_for_host(u, separator))
            .collect();
        let open = |path: &PathBuf| {
            let doc = self.docs.get(&DocKey::new(host_id, path.clone()))?;
            Some((doc, doc.owner.upgrade()?))
        };
        let now: HashMap<PathBuf, Rope> = targets
            .iter()
            .filter_map(|p| Some((p.clone(), open(p)?.1.read(cx).text().clone())))
            .collect();
        let server_heard: HashMap<PathBuf, Rope>;
        let baseline = match baseline {
            Some(baseline) => baseline,
            None => {
                server_heard = targets
                    .iter()
                    .filter_map(|p| {
                        let (doc, _) = open(p)?;
                        Some((p.clone(), doc.sent.clone().filter(|_| !doc.dirty)?))
                    })
                    .collect();
                &server_heard
            }
        };
        first_stale(&targets, &now, baseline)
    }
}

fn spawn_apply(
    host: SharedHost,
    per_file: Vec<(Uri, Vec<lsp_types::TextEdit>)>,
    encoding: Encoding,
    cx: &mut App,
) {
    let host_id = host.id();
    let separator = host.separator();
    cx.spawn(async move |cx| {
        for (uri, edits) in per_file {
            let Some(path) = uri_to_path_for_host(&uri, separator) else {
                continue;
            };
            let doc_key = DocKey::new(host_id, path.clone());
            let target = cx.update(|cx| {
                let store = cx.try_global::<LspStore>()?;
                let doc = store.docs.get(&doc_key)?;
                let input = doc.owner.upgrade()?;
                let window = doc
                    .window
                    .or_else(|| cx.active_window())
                    .or_else(|| cx.windows().first().copied())?;
                Some((input, window))
            });
            match target {
                Some((input, window)) => {
                    let _ = window.update(cx, |_, window, cx| {
                        input.update(cx, |state, cx| {
                            let text = state.text().clone();
                            let edits = convert::edits_to_editor(&text, &edits, encoding);
                            state.apply_lsp_edits(&edits, window, cx);
                        });
                    });
                }
                None => {
                    let host = host.clone();
                    let written = cx
                        .background_spawn(async move {
                            let bytes = host.read_file(&path, 16 * 1024 * 1024)?;
                            let text = String::from_utf8(bytes)?;
                            let new = convert::apply_edits(&text, &edits, encoding);
                            host.write_file(&path, new.as_bytes())?;
                            anyhow::Ok(())
                        })
                        .await;
                    if let Err(e) = written {
                        log::warn!("lsp: could not apply an edit to {}: {e:#}", uri.as_str());
                    }
                }
            }
        }
    })
    .detach();
}

/// A workspace edit's text edits, file by file. Creating, renaming and
/// deleting files are not supported (lyrel does not advertise them).
pub fn workspace_edit_files(
    edit: lsp_types::WorkspaceEdit,
) -> Vec<(Uri, Vec<lsp_types::TextEdit>)> {
    use lsp_types::{DocumentChangeOperation, DocumentChanges, OneOf};
    let mut out: Vec<(Uri, Vec<lsp_types::TextEdit>)> = Vec::new();
    let mut push =
        |uri: Uri, edits: Vec<lsp_types::TextEdit>| match out.iter_mut().find(|(u, _)| *u == uri) {
            Some((_, existing)) => existing.extend(edits),
            None => out.push((uri, edits)),
        };
    let text_edits = |edits: Vec<OneOf<lsp_types::TextEdit, lsp_types::AnnotatedTextEdit>>| {
        edits
            .into_iter()
            .map(|e| match e {
                OneOf::Left(e) => e,
                OneOf::Right(a) => a.text_edit,
            })
            .collect::<Vec<_>>()
    };
    match edit.document_changes {
        Some(DocumentChanges::Edits(edits)) => {
            for e in edits {
                push(e.text_document.uri, text_edits(e.edits));
            }
        }
        Some(DocumentChanges::Operations(ops)) => {
            for op in ops {
                if let DocumentChangeOperation::Edit(e) = op {
                    push(e.text_document.uri, text_edits(e.edits));
                }
            }
        }
        None => {
            let mut changes: Vec<_> = edit.changes.unwrap_or_default().into_iter().collect();
            changes.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
            for (uri, edits) in changes {
                push(uri, edits);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
