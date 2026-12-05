//! The unified `Host` seam and the C-free base implementations behind it.
//!
//! Everything a thin client needs to speak to a machine's files, git, search
//! and agent sessions lives here, free of PTY engines, SSH stacks, SQLite C
//! bindings and sampling libraries. `lyrel-core` re-exports this module
//! wholesale and adds the heavyweight adapters: the read-only SQLite engine,
//! whole-host metrics sampling, the remote SSH host and the server listener.

pub mod content_search;
pub mod control;
pub mod disk;
mod file_version;
pub mod local;
pub mod lyrel_usage;
pub mod metrics;
pub mod path;
pub mod read;
mod read_lease;
pub mod session_operations;
pub mod sqlite;
pub mod stdio;
pub mod transfer;

pub use stdio::{
    STDIO_EVENT_CHANNEL_CAP, StdioProcessControl, StdioProcessEvent, StdioProcessGuard,
    StdioProcessHandle, StdioProcessSpec, StdioStdinWriter, StdioStdoutReader, StdioStream,
};

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::OnceLock;
use std::thread::ThreadId;

pub use crate::core::shells::ShellInventory;

/// Discovery-only non-secret selectors, in addition to the durable scope keys.
/// Never expose arbitrary environment lookups over a Host.
const AGENT_DISCOVERY_ENV: &[&str] = &[
    "APPDATA",
    "LOCALAPPDATA",
    "HERMES_DATA_DIR_SUFFIX",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_CONFIG",
    "PI_PACKAGE_DIR",
    "CLAUDE_CONFIG_DIR",
    "PROGRAMDATA",
    "LYREL_HOST_OS",
    "LYREL_OMP_IMAGE_CONFIG",
];

/// Whether `key` is one of the durable agent-scope selectors or the
/// discovery-only list — the only environment names a Host ever forwards.
pub fn is_agent_environment_key(key: &str) -> bool {
    session_operations::SCOPE_ENV.contains(&key) || AGENT_DISCOVERY_ENV.contains(&key)
}

/// This process's values for the environment keys Hosts are allowed to carry.
pub fn local_agent_environment() -> std::collections::BTreeMap<String, String> {
    let mut environment: std::collections::BTreeMap<String, String> = session_operations::SCOPE_ENV
        .iter()
        .chain(AGENT_DISCOVERY_ENV)
        .filter_map(|key| std::env::var(key).ok().map(|value| ((*key).into(), value)))
        .collect();
    // Host metadata, not a user-supplied override or arbitrary environment RPC.
    environment.insert("LYREL_HOST_OS".into(), std::env::consts::OS.into());
    environment
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct HostId(pub u64);

impl HostId {
    pub const LOCAL: HostId = HostId(0);

    pub fn from_connection_key(key: &str) -> HostId {
        let h = fnv1a64(key.as_bytes());
        HostId(if h == 0 { 1 } else { h })
    }

    pub fn is_local(self) -> bool {
        self == HostId::LOCAL
    }
}

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

static UI_THREAD: OnceLock<ThreadId> = OnceLock::new();

pub fn register_ui_thread() {
    let _ = UI_THREAD.set(std::thread::current().id());
}

pub fn is_ui_thread() -> bool {
    UI_THREAD
        .get()
        .is_some_and(|t| *t == std::thread::current().id())
}

#[inline]
pub fn guard_off_ui() {
    debug_assert!(
        !is_ui_thread(),
        "Host call on the UI thread — route it through ui::host_ops::HostOps"
    );
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub ignored: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Meta {
    pub is_dir: bool,
    pub is_symlink: bool,
    pub len: u64,
    pub mtime: Option<MTime>,
    pub readonly: bool,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct MTime {
    pub secs: i64,
    pub nanos: u32,
}

impl MTime {
    pub fn from_system_time(t: std::time::SystemTime) -> MTime {
        match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => MTime {
                secs: d.as_secs() as i64,
                nanos: d.subsec_nanos(),
            },
            Err(e) => {
                let d = e.duration();
                let (secs, nanos) = if d.subsec_nanos() == 0 {
                    (-(d.as_secs() as i64), 0)
                } else {
                    (-(d.as_secs() as i64) - 1, 1_000_000_000 - d.subsec_nanos())
                };
                MTime { secs, nanos }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Output {
    pub status: Option<i32>,
    #[serde(with = "b64")]
    pub stdout: Vec<u8>,
    #[serde(with = "b64")]
    pub stderr: Vec<u8>,
}

/// Base64 serde adapter shared by every byte-carrying wire value. `pub` so
/// sibling crates' wire types can reuse the exact same encoding.
#[doc(hidden)]
pub mod b64 {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize as _, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD.decode(&s).map_err(serde::de::Error::custom)
    }
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    pub fn stdout_trimmed(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    pub fn stderr_trimmed(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchHit {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub ignored: bool,
}

/// What [`Host::search_content`] looks for.
///
/// Every flag defaults to off, so a peer that grows a field later still reads
/// an older client's query the way that client meant it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ContentQuery {
    /// The text to find — or, with `regex`, the expression.
    pub pattern: String,
    #[serde(default)]
    pub case_sensitive: bool,
    /// Only where the match starts and ends on a word boundary.
    #[serde(default)]
    pub whole_word: bool,
    /// `pattern` is a regular expression (Rust `regex` syntax) rather than
    /// literal text.
    #[serde(default)]
    pub regex: bool,
    /// Walk dot-directories and gitignored paths too, as the name search's
    /// flag of the same name does.
    #[serde(default)]
    pub show_hidden: bool,
}

/// How far one [`Host::search_content`] may go before it stops and says it
/// stopped. Every cap reached is reported as `truncated`, never as silence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ContentLimits {
    /// Matching lines across every file.
    pub max_hits: u64,
    /// Matching lines taken from one file; the rest of that file is skipped.
    pub max_hits_per_file: u64,
    /// Files opened and read. The walk stops at this many.
    pub max_files: u64,
    /// A file longer than this is not read at all — a minified bundle or a
    /// data dump is not source anyone is searching.
    pub max_file_bytes: u64,
    /// Wall-clock budget for the whole search, so a huge tree answers with
    /// what it found instead of running into the caller's deadline.
    pub max_millis: u64,
}

impl Default for ContentLimits {
    fn default() -> Self {
        ContentLimits {
            max_hits: 2000,
            max_hits_per_file: 100,
            max_files: 20_000,
            max_file_bytes: 1024 * 1024,
            max_millis: 10_000,
        }
    }
}

/// One matching line.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContentHit {
    pub path: PathBuf,
    /// 1-based.
    pub line: u32,
    /// 1-based, in characters, of the first match on the line in the file —
    /// what an editor's cursor wants, independent of how `text` was cut.
    pub column: u32,
    /// The line as shown: leading whitespace dropped, and a line too long to
    /// show cut down to a window around its first match, with `…` marking
    /// each cut.
    pub text: String,
    /// Byte ranges of each match within `text`, in order, never overlapping,
    /// always on character boundaries.
    pub ranges: Vec<ContentRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContentRange {
    pub start: u32,
    pub end: u32,
}

/// What a [`Host::search_content`] found, in walk order: files sorted by path
/// within each directory, lines in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContentResults {
    pub hits: Vec<ContentHit>,
    /// A limit in [`ContentLimits`] cut the search short, so there may be
    /// more matches than `hits` holds.
    pub truncated: bool,
    /// How many files were actually read.
    #[serde(default)]
    pub files_searched: u64,
}

pub struct WatchSub {
    rx: smol::channel::Receiver<Vec<PathBuf>>,
    inner: Box<dyn WatchHandle>,
}

impl WatchSub {
    pub fn new(rx: smol::channel::Receiver<Vec<PathBuf>>, inner: Box<dyn WatchHandle>) -> WatchSub {
        WatchSub { rx, inner }
    }

    pub fn events(&self) -> &smol::channel::Receiver<Vec<PathBuf>> {
        &self.rx
    }

    pub fn set_dirs(&self, dirs: &[PathBuf]) -> io::Result<()> {
        self.inner.set_dirs(dirs)
    }
}

pub trait WatchHandle: Send + Sync {
    fn set_dirs(&self, dirs: &[PathBuf]) -> io::Result<()>;
}

/// One file opened on its Host, bound to the version the Host observed.
///
/// A read session is the unit of coherence for segmented reads: every segment
/// comes from the version opened here, or the Host invalidates the session.
/// Implementations release any file handle or server-side resource on drop.
pub trait HostRead: Send {
    /// The metadata of the version this session is bound to.
    fn meta(&self) -> Meta;

    /// Up to `max_bytes` bytes from the current offset; empty at the end of
    /// the opened version. A change under the session is [`read::file_changed`].
    fn read_segment(&mut self, max_bytes: u64) -> io::Result<Vec<u8>>;
}

/// Result of [`Host::open_read_validated`].
pub enum ValidatedRead {
    /// The source's strong ETag matches the caller's cached ETag.
    NotModified { meta: Meta, etag: String },
    /// The source changed (or no cached ETag was supplied); `reader` is bound
    /// to the exact file version whose `etag` was computed.
    Modified {
        reader: Box<dyn HostRead>,
        etag: String,
    },
}

/// One streaming file write session staged on its Host.
///
/// Segments are written sequentially (each at most `transfer::SEGMENT_BYTES_MAX`),
/// and the target path is only updated when [`HostWrite::commit`] succeeds.
/// Dropping or calling [`HostWrite::cancel`] removes any temporary staging file
/// and releases the server-side session without touching the target path.
pub trait HostWrite: Send {
    /// Append `bytes` (at most `transfer::SEGMENT_BYTES_MAX`) to the staged file.
    fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// Flush and publish the staged file at its target path, returning the
    /// resulting metadata.
    fn commit(self: Box<Self>) -> io::Result<Meta>;

    /// Abort the write session and remove its staging file.
    fn cancel(self: Box<Self>);
}

/// A version covers the original encoded bytes, including any BOM and line endings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentVersion {
    len: u64,
    sha256: [u8; 32],
}

impl DocumentVersion {
    pub fn of_bytes(bytes: &[u8]) -> Self {
        use sha2::{Digest as _, Sha256};
        Self {
            len: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        }
    }

    pub fn from_digest(len: u64, sha256: [u8; 32]) -> Self {
        Self { len, sha256 }
    }

    pub fn byte_len(self) -> u64 {
        self.len
    }

    pub fn digest(self) -> [u8; 32] {
        self.sha256
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteBaseline {
    Version(DocumentVersion),
    Missing,
    /// Reserved for a write whose caller explicitly chose to replace the target.
    Overwrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentWrite {
    Saved {
        version: DocumentVersion,
        mtime: Option<MTime>,
    },
    Conflict {
        mtime: Option<MTime>,
    },
}

// Host impls that cannot enforce this contract must refuse before writing.
pub trait Host: Send + Sync + 'static {
    fn id(&self) -> HostId;

    /// Whole-machine metrics, never process-tree totals. The local daemon's
    /// native Host implements this; unsupported transports must not substitute
    /// the GUI's machine. Blocking calls belong on the Host executor.
    fn host_metrics(&self) -> io::Result<metrics::HostMetrics> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host metrics are unavailable on this transport",
        ))
    }

    /// Lyrel's own component usage for this host's daemon process, stamped
    /// with the daemon instance. Appended to the [`Host::host_metrics`]
    /// answer on the wire; hosts that cannot attribute it say so here. The
    /// desktop application samples itself client-side and never crosses this
    /// seam.
    fn lyrel_usage(&self) -> io::Result<lyrel_usage::LyrelUsage> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Lyrel usage is unavailable on this transport",
        ))
    }

    /// Whether [`Host::lyrel_usage`] is actually backed by a sampler, so a
    /// server can advertise the capability without sampling to learn it.
    /// Asking a host that answers `false` still fails closed with
    /// `Unsupported`.
    fn has_lyrel_usage(&self) -> bool {
        false
    }

    /// Top whole-host processes ordered by CPU/memory usage.
    fn host_procs(&self) -> io::Result<crate::daemon::protocol::HostProcs> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host processes are unavailable on this transport",
        ))
    }

    /// Whether [`Host::host_procs`] is backed by a real sampler on this host.
    fn has_host_procs(&self) -> bool {
        false
    }

    /// Terminate one verified host process by its (pid, birth-stamp) identity.
    fn host_end_process(
        &self,
        _target: crate::daemon::protocol::ProcIdentity,
    ) -> io::Result<crate::daemon::protocol::EndProcessOutcome> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host process termination is unavailable on this transport",
        ))
    }

    /// Size of a bounded directory walk and capacity of its containing volume,
    /// computed on the owning host. Run on the Host executor.
    fn disk_usage(&self, _dir: &Path) -> io::Result<disk::DiskUsage> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "disk usage is unavailable on this transport",
        ))
    }

    /// How far away this host is: the round trip to it, measured now.
    ///
    /// `None` from a host with no link to measure — the local one, whose
    /// "peer" is this process's own daemon over a Unix socket — and from a
    /// remote one whose link is down or has not answered a ping yet.
    fn link_rtt(&self) -> Option<std::time::Duration> {
        None
    }

    /// Operating system identifier of the host (`std::env::consts::OS`, e.g.
    /// `"windows"`, `"macos"`, `"linux"`), when known. Used by display helpers
    /// such as `readable_path_for_os` so cross-OS formatting follows the target
    /// host rather than the desktop client.
    fn os(&self) -> Option<&str> {
        None
    }

    fn separator(&self) -> char;

    fn join(&self, dir: &Path, name: &str) -> PathBuf {
        default_join(dir, name, self.separator())
    }

    fn is_absolute(&self, p: &Path) -> bool;

    fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>>;

    fn stat(&self, p: &Path) -> io::Result<Meta>;

    fn exists(&self, p: &Path) -> bool {
        self.stat(p).is_ok()
    }

    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>>;

    /// Open `p` as a versioned read session, or report that this transport
    /// cannot. Never falls back to [`Host::read_file`]: a caller that needs a
    /// coherent large read must see the missing capability, not a whole-file
    /// read dressed as one.
    ///
    /// The returned session owns its file handle (or server-side equivalent)
    /// until dropped; `LocalHost` refuses when the volume cannot report change
    /// metadata, because `(len, mtime)` alone cannot prove one version.
    fn open_read(&self, _p: &Path) -> io::Result<Box<dyn HostRead>> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not support versioned segmented reads",
        ))
    }

    /// Open `p` as a versioned read session validated with a strong content
    /// ETag. When `if_none_match` matches the file's current strong ETag,
    /// returns [`ValidatedRead::NotModified`] without keeping a file handle
    /// open; otherwise returns [`ValidatedRead::Modified`] bound to the exact
    /// version whose ETag was computed.
    fn open_read_validated(
        &self,
        _p: &Path,
        _if_none_match: Option<&str>,
    ) -> io::Result<ValidatedRead> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not support ETag-validated reads",
        ))
    }

    /// Open `path` as one read-only SQLite read view, or report that this
    /// transport cannot browse databases. Nothing here writes, recovers or
    /// changes the journal mode: a database that would need that is refused.
    ///
    /// The view is owned by this Host and closed by [`Host::sqlite_close`],
    /// by idleness/age on the far side, or by the connection that opened it.
    /// A caller must not silently reopen a path per page; that would present
    /// pages from different database versions as one view.
    fn sqlite_open(
        &self,
        _path: &Path,
        _cancel: &sqlite::SqliteCancel,
    ) -> io::Result<sqlite::SqliteOpened> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this host cannot browse SQLite databases",
        ))
    }

    /// The columns of one table or view in an open read view's version.
    fn sqlite_columns(
        &self,
        _view: u64,
        _table: &str,
        _cancel: &sqlite::SqliteCancel,
    ) -> io::Result<sqlite::SqliteColumns> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this host cannot browse SQLite databases",
        ))
    }

    fn sqlite_count(
        &self,
        _view: u64,
        _query: &sqlite::SqliteQuery,
        _cancel: &sqlite::SqliteCancel,
    ) -> io::Result<u64> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this host cannot browse SQLite databases",
        ))
    }

    fn sqlite_page(
        &self,
        _view: u64,
        _query: &sqlite::SqliteQuery,
        _cancel: &sqlite::SqliteCancel,
    ) -> io::Result<sqlite::SqlitePage> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this host cannot browse SQLite databases",
        ))
    }

    /// One complete cell value, in a bounded chunk. TEXT and BLOB return raw
    /// bytes from `offset`; INTEGER and REAL come back whole and exact.
    fn sqlite_value(
        &self,
        _view: u64,
        _query: &sqlite::SqliteQuery,
        _cell: sqlite::SqliteCellRead,
        _cancel: &sqlite::SqliteCancel,
    ) -> io::Result<sqlite::SqliteValue> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this host cannot browse SQLite databases",
        ))
    }

    /// Close a read view early. Unknown ids are already closed; this must not
    /// block the caller on the far side and must never be a write.
    fn sqlite_close(&self, _view: u64) {}

    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf>;

    /// The stored target of a symbolic link or junction, without resolving it.
    /// Relative targets remain relative to the link's parent on this Host;
    /// dangling links are readable. Callers must not fall back to another Host.
    fn read_link(&self, _p: &Path) -> io::Result<PathBuf> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not support reading link targets",
        ))
    }

    fn search(
        &self,
        roots: &[PathBuf],
        query: &str,
        limit: usize,
        max_dirs: usize,
        show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>>;

    /// Search file *contents* under `roots` — the right panel's Search tab.
    ///
    /// Walks the way [`Host::search`] does: `.gitignore` honoured (with or
    /// without a repository), dot-directories skipped, both unless
    /// `query.show_hidden`. Binary files and files over
    /// `limits.max_file_bytes` are skipped. A pattern that does not compile is
    /// [`io::ErrorKind::InvalidInput`]; a host that cannot search contents at
    /// all is [`io::ErrorKind::Unsupported`], which callers must tell apart
    /// from "no matches".
    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &ContentQuery,
        limits: &ContentLimits,
    ) -> io::Result<ContentResults>;

    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta>;

    fn write_document(&self, _: &Path, _: &[u8], _: WriteBaseline) -> io::Result<DocumentWrite> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host cannot enforce the requested document write baseline",
        ))
    }

    /// Open a streaming write session targeting `p` on this Host, or report
    /// that this transport does not support chunked writes. Never falls back
    /// silently to [`Host::write_file`]; callers decide whether a bounded
    /// whole-file write is acceptable when this returns `Unsupported`.
    fn open_write(&self, _p: &Path) -> io::Result<Box<dyn HostWrite>> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not support streaming file writes",
        ))
    }

    /// Copy a file or directory tree from `from` to `to` directly on this Host,
    /// preserving permission bits without transferring payload bytes through
    /// the caller. Fails closed with `Unsupported` on transports that do not
    /// implement server-side copy.
    fn copy_path(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not support server-side copy",
        ))
    }

    fn create_file_new(&self, p: &Path) -> io::Result<()>;

    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()>;

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()>;

    fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>>;

    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output>;

    /// One file version addressed by a git revision expression, bounded by
    /// `max_bytes` on the host that owns the repository.
    ///
    /// `spec` is what `git cat-file` takes: `:path` for the index and
    /// `rev:path` for a named revision. `Ok(None)` means the side does not
    /// exist — an added, deleted, or initial-commit side, which Git itself
    /// defines as empty. A transport that cannot answer says `Unsupported`;
    /// callers must show that capability gap rather than fall back to an
    /// unbounded `git show` that the budget never reaches.
    fn git_blob(&self, _cwd: &Path, _spec: &str, _max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this host cannot read one revision-addressed file version",
        ))
    }

    /// The repository `cwd` is in, answered without running `git` — or
    /// `None` when this host cannot, and [`crate::core::git::probe_repo`]
    /// asks `git` instead.
    ///
    /// Only this machine answers. A remote host could read the same files on
    /// its side, but asking it to would be a request its server has never
    /// heard of, and one of those takes the whole link down; the `git` it
    /// runs over there has no Xcode shim to trip on anyway.
    fn repo_head(&self, _cwd: &Path) -> Option<Option<crate::core::git::head::RepoHead>> {
        None
    }

    /// `git`, but with an explicit ceiling on how long to wait for the far side.
    ///
    /// Network verbs (`fetch`/`pull`/`push`) run for as long as the network
    /// takes, which is minutes, not the seconds an interactive query is allowed.
    ///
    /// `LocalHost` deliberately does not override this: `Command::output()`
    /// blocks until the child exits and has no timeout of its own, so waiting
    /// "until the deadline" and waiting "until git is done" are the same wait —
    /// forwarding to `git` is the honest implementation, not a stub. `RemoteHost`
    /// does override it, because its per-request deadline is sized for
    /// interactive queries and a push walks straight into it.
    ///
    /// The reply is still the plain `Git` request on the wire, so a server that
    /// predates this method serves it unchanged.
    fn git_with_deadline(
        &self,
        cwd: &Path,
        args: &[&str],
        deadline: std::time::Duration,
    ) -> io::Result<Output> {
        let _ = deadline;
        self.git(cwd, args)
    }

    fn git_lines(
        &self,
        cwd: &Path,
        args: &[&str],
        on_line: &mut dyn FnMut(&str),
    ) -> io::Result<Option<i32>> {
        let out = self.git(cwd, args)?;
        let mut split = crate::core::git::LineSplitter::default();
        split.push(&out.stdout, &mut *on_line);
        split.finish(&mut *on_line);
        Ok(out.status)
    }

    fn shells(&self) -> io::Result<ShellInventory>;

    /// This Host's default storage/profile selectors; pane overrides still come from its bridge.
    fn agent_environment(&self) -> io::Result<std::collections::BTreeMap<String, String>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not report its agent environment",
        ))
    }

    /// Past coding-agent sessions on this host, most recent first.
    /// A host that cannot look has none to offer. With `directory`, the
    /// answer is filtered to sessions that ran there before the recent cap
    /// is applied — hosts whose providers cannot filter exactly (a service
    /// that only pages a recency window) ignore it and answer unscoped, and
    /// the caller treats their cap as a partial source.
    fn agent_sessions(
        &self,
        directory: Option<&Path>,
    ) -> io::Result<Vec<crate::core::agent_history::PastSession>> {
        let _ = directory;
        Ok(Vec::new())
    }

    /// Blocking session preparation on this host. GUI callers use HostOps;
    /// CLI callers may call directly. Never opens or replaces an existing pane.
    fn session_operation(
        &self,
        request: &session_operations::SessionOperation,
    ) -> Result<session_operations::PreparedSession, session_operations::SessionOperationError>
    {
        session_operations::prepare(self, request)
    }

    /// OpenCode metadata from this Host's explicit service/client scope.
    fn opencode_sessions(
        &self,
        request: &session_operations::SessionOperation,
    ) -> Result<
        Vec<crate::core::agent_history::PastSession>,
        session_operations::SessionOperationError,
    > {
        guard_off_ui();
        use session_operations::{SessionErrorKind, SessionOperationError};
        let error = |kind, message: &str| SessionOperationError {
            kind,
            message: message.into(),
            retained: None,
        };
        if request.expected_host != self.id().0 {
            return Err(error(
                SessionErrorKind::WrongHost,
                "OpenCode history belongs to another Host",
            ));
        }
        if !self.is_connected() {
            return Err(error(
                SessionErrorKind::Connection,
                "OpenCode history Host is disconnected",
            ));
        }
        if !self.id().is_local() {
            return Err(error(
                SessionErrorKind::Unsupported,
                "OpenCode history requires its data-owning Host transport",
            ));
        }
        let mut request = request.clone();
        if request.cwd.as_os_str().is_empty() {
            request.cwd = std::env::current_dir().map_err(|_| {
                error(
                    SessionErrorKind::Directory,
                    "OpenCode history Host has no current directory",
                )
            })?;
        }
        if !self.is_absolute(&request.cwd) || !self.stat(&request.cwd).is_ok_and(|m| m.is_dir) {
            return Err(error(
                SessionErrorKind::Directory,
                "OpenCode history requires a valid directory on its Host",
            ));
        }
        session_operations::opencode::sessions(&request)
    }

    /// OpenCode metering is always queried on its owning Host, never a GUI fallback.
    fn opencode_statistics(
        &self,
        request: &session_operations::SessionOperation,
    ) -> Result<
        session_operations::opencode::OpenCodeStatistics,
        session_operations::SessionOperationError,
    > {
        guard_off_ui();
        use session_operations::{SessionErrorKind, SessionOperationError};
        let error = |kind, message: &str| SessionOperationError {
            kind,
            message: message.into(),
            retained: None,
        };
        if request.expected_host != self.id().0 {
            return Err(error(
                SessionErrorKind::WrongHost,
                "OpenCode statistics belongs to another Host",
            ));
        }
        if !self.is_connected() {
            return Err(error(
                SessionErrorKind::Connection,
                "OpenCode statistics Host is disconnected",
            ));
        }
        if !self.id().is_local() {
            return Err(error(
                SessionErrorKind::Unsupported,
                "OpenCode statistics requires its data-owning Host transport",
            ));
        }
        if request.agent != crate::core::cli_agent::CLIAgent::OpenCode
            || !self.is_absolute(&request.cwd)
            || !self.stat(&request.cwd).is_ok_and(|m| m.is_dir)
        {
            return Err(error(
                SessionErrorKind::Directory,
                "OpenCode statistics requires a valid native Host directory and agent",
            ));
        }
        session_operations::opencode::statistics(request)
    }

    /// Hermes CLI metadata from this Host's native home/profile.
    fn hermes_sessions(
        &self,
        request: &session_operations::SessionOperation,
    ) -> Result<
        Vec<crate::core::agent_history::PastSession>,
        session_operations::SessionOperationError,
    > {
        guard_off_ui();
        use session_operations::{SessionErrorKind, SessionOperationError};
        let error = |kind, message: &str| SessionOperationError {
            kind,
            message: message.into(),
            retained: None,
        };
        if request.expected_host != self.id().0 {
            return Err(error(
                SessionErrorKind::WrongHost,
                "Hermes history belongs to another Host",
            ));
        }
        if !self.is_connected() {
            return Err(error(
                SessionErrorKind::Connection,
                "Hermes history Host is disconnected",
            ));
        }
        if !self.id().is_local() {
            return Err(error(
                SessionErrorKind::Unsupported,
                "Hermes history requires its data-owning Host transport",
            ));
        }
        let mut request = request.clone();
        if request.cwd.as_os_str().is_empty() {
            request.cwd = std::env::current_dir().map_err(|_| {
                error(
                    SessionErrorKind::Directory,
                    "Hermes history Host has no current directory",
                )
            })?;
        }
        if !self.is_absolute(&request.cwd) || !self.stat(&request.cwd).is_ok_and(|m| m.is_dir) {
            return Err(error(
                SessionErrorKind::Directory,
                "Hermes history requires a valid directory on its Host",
            ));
        }
        session_operations::hermes::sessions(&request)
    }

    /// Public Hermes stored usage on the data-owning Host, scoped by the launcher.
    fn hermes_statistics(
        &self,
        request: &session_operations::SessionOperation,
    ) -> Result<serde_json::Value, session_operations::SessionOperationError> {
        guard_off_ui();
        use session_operations::{SessionErrorKind, SessionOperationError};
        let error = |kind, message: &str| SessionOperationError {
            kind,
            message: message.into(),
            retained: None,
        };
        if request.expected_host != self.id().0 {
            return Err(error(
                SessionErrorKind::WrongHost,
                "Hermes statistics belongs to another Host",
            ));
        }
        if !self.is_connected() {
            return Err(error(
                SessionErrorKind::Connection,
                "Hermes statistics Host is disconnected",
            ));
        }
        if !self.id().is_local() {
            return Err(error(
                SessionErrorKind::Unsupported,
                "Hermes statistics requires its data-owning Host transport",
            ));
        }
        if !self.is_absolute(&request.cwd) || !self.stat(&request.cwd).is_ok_and(|m| m.is_dir) {
            return Err(error(
                SessionErrorKind::Directory,
                "Hermes statistics requires a valid Host directory",
            ));
        }
        session_operations::hermes::statistics(request)
    }

    /// Bounded native session deletion on this Host: Prepare revalidates each
    /// group's store identity and computes the exact native cascade per
    /// target; Execute removes exactly the confirmed target sets inside the
    /// provider's own write transaction and reports per-target outcomes.
    /// GUI callers use HostOps; the operation never opens or replaces a pane.
    fn session_batch(
        &self,
        request: &session_operations::batch::SessionBatchRequest,
    ) -> Result<
        session_operations::batch::SessionBatchReply,
        session_operations::SessionOperationError,
    > {
        session_operations::batch::run(self, request)
    }

    fn watch(&self, dirs: &[PathBuf]) -> io::Result<WatchSub>;

    fn is_connected(&self) -> bool {
        true
    }

    /// Whether this Host represents a full machine (local or remote
    /// lyrel-server) rather than a pane-scoped adapter such as `SftpHost`.
    fn is_machine_host(&self) -> bool {
        true
    }

    /// Whether this Host supports controlled stdio child processes
    /// ([`Host::resolve_executable`] and [`Host::spawn_stdio`]): `true` for
    /// `LocalHost` and for a `RemoteHost` whose peer negotiated
    /// [`crate::daemon::control::feature::LSP_PROCESS_V1`].
    fn supports_lsp_process(&self) -> bool {
        false
    }

    /// Resolve an executable name or path on this Host (searching `PATH` and
    /// platform executable extensions such as `PATHEXT` on Windows). Returns
    /// `Ok(None)` when not found.
    fn resolve_executable(&self, _program: &str) -> io::Result<Option<PathBuf>> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not support executable resolution",
        ))
    }

    /// Spawn a controlled stdio child process on this Host with piped stdin,
    /// stdout, and stderr. The returned handle terminates and reaps the child
    /// on close or drop.
    fn spawn_stdio(&self, _spec: StdioProcessSpec) -> io::Result<StdioProcessHandle> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host does not support controlled stdio processes",
        ))
    }

    /// What is running inside one of this host's panes, and what it is
    /// listening on — or `None` where this host cannot say.
    ///
    /// `None` is not "nothing is running": it is the answer from a host whose
    /// panes are somebody else's to describe. The local host gives it, because
    /// its panes belong to the daemon the caller asks directly; so does a peer
    /// too old to know the request. Callers must keep the two apart — an empty
    /// list means the pane really is serving nothing, and drawing "no ports"
    /// over "we could not ask" is how a remote pane came to look idle while a
    /// dev server was up in it.
    fn pane_procs(&self, _pane_id: u64) -> Option<crate::daemon::protocol::PaneProcs> {
        None
    }

    /// The verified scope ending one of this host's pane processes would
    /// cover, for the End Process confirmation dialog — or `None` where this
    /// host cannot vouch for it (no link, or a peer too old to answer). `Err`
    /// carries the owning daemon's refusal reason: the selected row is stale,
    /// the pid was reused, or the process no longer belongs to the pane.
    fn pane_end_process_plan(
        &self,
        _pane_id: u64,
        _pid: u32,
        _started: Option<u64>,
    ) -> Option<Result<crate::daemon::protocol::EndProcessPlan, String>> {
        None
    }

    /// Terminate exactly the confirmed identities in a previously planned
    /// scope and report one outcome per identity. `None` where
    /// [`Host::pane_end_process_plan`] is `None`; the caller must not offer
    /// the action where it cannot first confirm the scope.
    fn pane_end_process(
        &self,
        _pane_id: u64,
        _scope: &[crate::daemon::protocol::ProcIdentity],
    ) -> Option<Vec<crate::daemon::protocol::EndProcessOutcome>> {
        None
    }
}

/// Did this watch event mean something *changed*, or only that something was
/// *read*?
///
/// The distinction does not exist on macOS, and on Linux it decides whether a
/// watch can feed itself. `notify`'s inotify backend asks for `IN_OPEN`, so
/// every `open(2)` under a watched directory arrives as an event — and the one
/// thing every consumer of a watch does with an event is go and read the
/// directory it came from. Reading `.git/index` to answer "did the repository
/// change" is itself an event saying the repository may have changed, so the
/// answer schedules the next question, at whatever rate the debounce allows,
/// forever. Measured at ~2.6 `git status -uall` per second on an idle Source
/// Control panel before this filter existed (issue #523).
///
/// `IN_CLOSE_WRITE` also arrives as `Access`, and that one is a real write
/// finishing, so it stays. Everything else under `Access` is a reader.
pub fn is_content_change(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode};

    !matches!(
        kind,
        notify::EventKind::Access(
            AccessKind::Open(_) | AccessKind::Read | AccessKind::Close(AccessMode::Read),
        )
    )
}

pub fn default_join(dir: &Path, name: &str, sep: char) -> PathBuf {
    path::join(dir, name, sep)
}

pub type SharedHost = Arc<dyn Host>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a64_matches_the_published_vectors() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn zero_is_reserved_for_local() {
        assert!(HostId::LOCAL.is_local());
        for i in 0..2000u32 {
            let key = format!("ssh-direct:me@box{i}:22");
            assert!(!HostId::from_connection_key(&key).is_local());
        }
        assert!(!HostId::from_connection_key("").is_local());
    }

    #[test]
    fn connection_keys_map_to_stable_ids() {
        let a = HostId::from_connection_key("ssh-direct:me@box:22");
        assert_eq!(a, HostId::from_connection_key("ssh-direct:me@box:22"));
        assert_ne!(a, HostId::from_connection_key("ssh-direct:me@box:2222"));
        assert_ne!(a, HostId::from_connection_key("wsl:Ubuntu"));
    }

    #[test]
    fn default_join_uses_the_given_separator() {
        assert_eq!(
            default_join(Path::new("/home/me"), "src", '/'),
            PathBuf::from("/home/me/src")
        );
        assert_eq!(
            default_join(Path::new("/"), "etc", '/'),
            PathBuf::from("/etc")
        );
        assert_eq!(
            default_join(Path::new("/home/me/"), "src", '/'),
            PathBuf::from("/home/me/src")
        );
        assert_eq!(
            default_join(Path::new(r"C:\Users"), "me", '\\'),
            PathBuf::from(r"C:\Users\me")
        );
    }

    #[test]
    fn mtime_handles_both_sides_of_the_epoch() {
        use std::time::{Duration, UNIX_EPOCH};
        let t = UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700);
        assert_eq!(
            MTime::from_system_time(t),
            MTime {
                secs: 1_700_000_000,
                nanos: 123_456_700
            }
        );
        assert_eq!(
            MTime::from_system_time(UNIX_EPOCH),
            MTime { secs: 0, nanos: 0 }
        );
        let before = UNIX_EPOCH - Duration::new(1, 500_000_000);
        assert_eq!(
            MTime::from_system_time(before),
            MTime {
                secs: -2,
                nanos: 500_000_000
            }
        );
    }

    #[test]
    fn output_success_is_exit_zero_only() {
        let ok = Output {
            status: Some(0),
            stdout: b"  main\n".to_vec(),
            stderr: Vec::new(),
        };
        assert!(ok.success());
        assert_eq!(ok.stdout_trimmed(), "main");
        let bad = Output {
            status: Some(128),
            stdout: Vec::new(),
            stderr: b"not a git repository\n".to_vec(),
        };
        assert!(!bad.success());
        assert_eq!(bad.stderr_trimmed(), "not a git repository");
        let signalled = Output {
            status: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        assert!(!signalled.success());
    }

    #[test]
    fn output_text_is_lossy_not_fallible() {
        let o = Output {
            status: Some(0),
            stdout: vec![0xff, b'a', 0xfe],
            stderr: Vec::new(),
        };
        assert!(o.stdout_trimmed().contains('a'));
    }

    #[test]
    fn output_bytes_cross_json_as_base64() {
        let o = Output {
            status: Some(1),
            stdout: vec![0x00, 0xff, 0x80, b'h', b'i'],
            stderr: b"boom".to_vec(),
        };
        let json = serde_json::to_string(&o).unwrap();
        assert!(json.contains("\"stdout\":\"AP+AaGk=\""), "{json}");
        assert!(
            !json.contains('['),
            "bytes must not render as an array: {json}"
        );
        assert_eq!(serde_json::from_str::<Output>(&json).unwrap(), o);
    }

    #[test]
    fn value_types_round_trip_through_json() {
        let e = Entry {
            name: "src".into(),
            is_dir: true,
            is_symlink: false,
            ignored: false,
        };
        let back: Entry = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);

        let m = Meta {
            is_dir: false,
            is_symlink: true,
            len: 42,
            mtime: Some(MTime {
                secs: -1,
                nanos: 999_999_999,
            }),
            readonly: true,
        };
        let back: Meta = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);

        let h = SearchHit {
            name: "a.rs".into(),
            path: PathBuf::from("/tmp/a.rs"),
            is_dir: false,
            ignored: true,
        };
        let back: SearchHit = serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
        assert_eq!(back, h);
    }

    #[test]
    fn the_ui_guard_is_inert_without_registration() {
        guard_off_ui();
    }

    #[test]
    fn host_is_object_safe() {
        fn takes_dyn(_h: &dyn Host) {}
        let h: SharedHost = local::LocalHost::new();
        takes_dyn(&*h);
    }

    #[test]
    fn default_opencode_sessions_fails_closed_on_non_local_host() {
        struct NonLocalStub(HostId);
        impl Host for NonLocalStub {
            fn id(&self) -> HostId {
                self.0
            }
            fn separator(&self) -> char {
                '/'
            }
            fn is_absolute(&self, p: &Path) -> bool {
                p.to_string_lossy().starts_with('/')
            }
            fn read_dir(&self, _: &Path, _: Option<&Path>) -> io::Result<Vec<Entry>> {
                panic!("non-local default opencode_sessions must not touch filesystem")
            }
            fn stat(&self, _: &Path) -> io::Result<Meta> {
                panic!("non-local default opencode_sessions must not stat local paths")
            }
            fn exists(&self, _: &Path) -> bool {
                panic!("non-local default opencode_sessions must not probe paths")
            }
            fn read_file(&self, _: &Path, _: u64) -> io::Result<Vec<u8>> {
                panic!("non-local default opencode_sessions must not read files")
            }
            fn canonicalize(&self, _: &Path) -> io::Result<PathBuf> {
                panic!("non-local default opencode_sessions must not canonicalize")
            }
            fn search(
                &self,
                _: &[PathBuf],
                _: &str,
                _: usize,
                _: usize,
                _: bool,
            ) -> io::Result<Vec<SearchHit>> {
                panic!("non-local default opencode_sessions must not search")
            }
            fn search_content(
                &self,
                _: &[PathBuf],
                _: &ContentQuery,
                _: &ContentLimits,
            ) -> io::Result<ContentResults> {
                panic!("non-local default opencode_sessions must not search content")
            }
            fn write_file(&self, _: &Path, _: &[u8]) -> io::Result<Meta> {
                panic!("non-local default opencode_sessions must not write")
            }
            fn create_file_new(&self, _: &Path) -> io::Result<()> {
                panic!("non-local default opencode_sessions must not create files")
            }
            fn create_dir(&self, _: &Path, _: bool) -> io::Result<()> {
                panic!("non-local default opencode_sessions must not create dirs")
            }
            fn remove(&self, _: &Path, _: bool) -> io::Result<()> {
                panic!("non-local default opencode_sessions must not remove")
            }
            fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
                panic!("non-local default opencode_sessions must not rename")
            }
            fn repo_root(&self, _: &Path) -> io::Result<Option<PathBuf>> {
                panic!("non-local default opencode_sessions must not probe repo_root")
            }
            fn git(&self, _: &Path, _: &[&str]) -> io::Result<Output> {
                panic!("non-local default opencode_sessions must not run git")
            }
            fn shells(&self) -> io::Result<ShellInventory> {
                panic!("non-local default opencode_sessions must not query shells")
            }
            fn watch(&self, _: &[PathBuf]) -> io::Result<WatchSub> {
                panic!("non-local default opencode_sessions must not watch")
            }
            fn is_connected(&self) -> bool {
                true
            }
        }

        let host = NonLocalStub(HostId(7));
        let request = session_operations::SessionOperation {
            agent: crate::core::cli_agent::CLIAgent::OpenCode,
            kind: session_operations::SessionOperationKind::Resume,
            expected_host: 7,
            source_id: String::new(),
            cwd: PathBuf::new(),
            launch_argv: Vec::new(),
            scope: session_operations::SessionScope::default(),
        };
        let err = host
            .opencode_sessions(&request)
            .expect_err("non-local default opencode_sessions must fail closed");
        assert_eq!(err.kind, session_operations::SessionErrorKind::Unsupported);
    }
}
