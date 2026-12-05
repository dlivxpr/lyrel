use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::core::agent_history::{PastSession, Roots};
use crate::core::git;
use crate::core::gitignore::GitignoreChain;
use crate::host::disk::{DiskScanner, DiskUsage};
use crate::host::file_version::FileVersion;
use crate::host::metrics::HostMetrics;
use crate::host::read_lease::ReadLease;
use crate::host::sqlite::SqliteEngine;
use crate::host::transfer::SEGMENT_BYTES_MAX;
use crate::host::{
    ContentLimits, ContentQuery, ContentResults, DocumentVersion, DocumentWrite, Entry, Host,
    HostId, HostRead, HostWrite, MTime, Meta, Output, SearchHit, SharedHost, ShellInventory,
    WatchHandle, WatchSub, WriteBaseline, guard_off_ui,
};

const COALESCE_WINDOW: Duration = Duration::from_millis(100);

/// How often a directory on a WSL distro's share is re-read, since nothing
/// there says when it changed (#942).
const WSL_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How a full local Host answers [`Host::host_metrics`]. The platform
/// sampler lives in the crate that owns its dependencies (`lyrel-core` pulls
/// `sysinfo`); the C-free base constructor leaves this `None` and reports
/// metrics as unsupported, exactly like every transport without a link to
/// measure.
pub type MetricsSampler = fn() -> io::Result<HostMetrics>;

/// How a full local Host answers [`Host::lyrel_usage`]: the daemon-process
/// sampler, injected the same way as [`MetricsSampler`] and absent on the
/// same transports.
pub type LyrelUsageSampler = fn() -> io::Result<crate::host::lyrel_usage::LyrelUsage>;

/// How a full local Host answers [`Host::host_procs`].
pub type HostProcsSampler = fn() -> io::Result<crate::daemon::protocol::HostProcs>;

/// How a full local Host answers [`Host::host_end_process`].
pub type HostEndProcessHandler = fn(
    crate::daemon::protocol::ProcIdentity,
) -> io::Result<crate::daemon::protocol::EndProcessOutcome>;

/// What every git we spawn runs with, on top of what `git_output_with_env`
/// already sets: nothing may stop and ask a human anything.
///
/// It only bites when git reaches for a credential, which in practice is
/// `fetch`/`pull`/`push` — `status`, `diff` and `log` have nothing to prompt
/// about, so carrying it on the read path too costs nothing and buys the one
/// thing we cannot get any other way: the wire carries a single `Git` request
/// with no "this one talks to a network" bit, so the remote `lyrel-server`
/// arrives here with the same args and is protected by the same rule, without a
/// protocol change.
///
/// `git_output_with_env` already nulls stdin, and that is not enough — with no
/// `GIT_TERMINAL_PROMPT` git opens `/dev/tty` directly and blocks on it, which
/// is exactly the hang this prevents.
const NO_PROMPT_ENV: &[(&str, Option<&str>)] = &[
    // Fail instead of blocking on `Username for 'https://…'`.
    ("GIT_TERMINAL_PROMPT", Some("0")),
    // Nobody is watching for a password dialog a background probe popped up.
    ("GIT_ASKPASS", None),
    ("SSH_ASKPASS", None),
    // OpenSSH 8.4+; without it ssh may fall back to askpass on its own.
    ("SSH_ASKPASS_REQUIRE", Some("never")),
];

/// `NO_PROMPT_ENV`, plus a batch-mode ssh unless the user picked their own
/// `GIT_SSH_COMMAND` — replacing theirs would drop the identity file or jump
/// host they configured. `BatchMode=yes` bans only interactive password and
/// passphrase prompts; a key held by ssh-agent still authenticates.
///
/// A repository's `core.sshCommand` does lose to this, because that is git's
/// own precedence. Honouring it would mean a `git config` probe before every
/// call, and this is the read path too.
fn no_prompt_env() -> Vec<(&'static str, Option<&'static str>)> {
    let mut env = NO_PROMPT_ENV.to_vec();
    // `GIT_SSH` too: it is the older spelling of the same choice (plink on
    // Windows, most commonly), and `GIT_SSH_COMMAND` outranks it — forcing
    // ours would silently swap their transport out.
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && std::env::var_os("GIT_SSH").is_none() {
        env.push(("GIT_SSH_COMMAND", Some("ssh -o BatchMode=yes")));
    }
    env
}

/// The machine-this-process-runs-on Host.
///
/// The base [`LocalHost::new`] is C-free: it answers every filesystem, git,
/// search, watch and native agent-session request, and reports read-only
/// SQLite, metrics and disk scans as `Unsupported`. `lyrel-core` adds those
/// capabilities and live pane scopes through [`LocalHost::with_capabilities`].
pub struct LocalHost {
    gitignore: Arc<Mutex<GitignoreChain>>,
    /// Read-only SQLite views opened on this machine. One per Host so a
    /// remote control connection can track and close only its own ids.
    /// `None` on the C-free base: browsing is `Unsupported`, never faked.
    sqlite: Option<Arc<dyn SqliteEngine>>,
    /// The whole-host metrics sampler, injected by the crate that owns the
    /// platform sampling dependencies. `None` reports `Unsupported`.
    metrics: Option<MetricsSampler>,
    /// The Lyrel daemon-process usage sampler, injected by the same owner.
    /// `None` reports `Unsupported` and leaves the wire field absent.
    lyrel_usage: Option<LyrelUsageSampler>,
    host_procs: Option<HostProcsSampler>,
    host_end_process: Option<HostEndProcessHandler>,
    disk: Option<DiskScanner>,
    history_roots: fn() -> io::Result<Roots>,
}

impl LocalHost {
    /// The C-free base local Host: no SQLite engine, no metrics sampler.
    #[allow(clippy::new_ret_no_self)]
    pub fn new() -> SharedHost {
        Self::with_capabilities(None, None, None, None, None, None, Roots::local)
    }

    /// The base local Host's process-wide singleton.
    pub fn shared() -> SharedHost {
        static LOCAL: LazyLock<SharedHost> = LazyLock::new(LocalHost::new);
        LOCAL.clone()
    }

    /// Install the capabilities available in this process. Absent samplers
    /// and engines report `Unsupported`. The history callback can add live
    /// pane scopes without depending on `MachineStore`.
    pub fn with_capabilities(
        sqlite: Option<Arc<dyn SqliteEngine>>,
        metrics: Option<MetricsSampler>,
        lyrel_usage: Option<LyrelUsageSampler>,
        host_procs: Option<HostProcsSampler>,
        host_end_process: Option<HostEndProcessHandler>,
        disk: Option<DiskScanner>,
        history_roots: fn() -> io::Result<Roots>,
    ) -> SharedHost {
        Arc::new(LocalHost {
            gitignore: Arc::new(Mutex::new(GitignoreChain::default())),
            sqlite,
            metrics,
            lyrel_usage,
            host_procs,
            host_end_process,
            disk,
            history_roots,
        })
    }

    fn list(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<(Entry, PathBuf)>> {
        let mut out: Vec<(Entry, PathBuf)> = Vec::new();
        for e in fs::read_dir(dir)?.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let ft = e.file_type().ok();
            let is_symlink = ft.is_some_and(|t| t.is_symlink());
            #[cfg(windows)]
            // Windows DirEntry caches raw attributes from enumeration. Querying
            // every path again amplifies repeated ancestor checks in large parents.
            let is_symlink = is_symlink || e.metadata().is_ok_and(|md| is_reparse_point(&md));
            let is_dir = if is_symlink {
                fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false)
            } else {
                ft.is_some_and(|t| t.is_dir())
            };
            out.push((
                Entry {
                    name,
                    is_dir,
                    is_symlink,
                    ignored: false,
                },
                path,
            ));
        }

        let mut chain = self.gitignore.lock().unwrap_or_else(|e| e.into_inner());
        for (entry, path) in &mut out {
            entry.ignored = entry.name == ".git"
                || root.is_some_and(|root| chain.is_ignored(path, entry.is_dir, root));
        }
        drop(chain);

        sort_entries(&mut out);
        Ok(out)
    }
}

fn sort_entries(entries: &mut [(Entry, PathBuf)]) {
    entries.sort_by(|(a, _), (b, _)| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

#[cfg(windows)]
fn is_reparse_point(md: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Junctions are directory reparse points, but not FileType::is_symlink().
    // Treat all reparse points conservatively at the Host safety boundary.
    md.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}

/// The `Unsupported` error every sqlite method reports without an engine —
/// the same wording the `Host` trait defaults use, so capability callers see
/// one answer whether they reach for a bare `LocalHost` or any other
/// transport that cannot browse.
fn sqlite_unsupported<T>() -> io::Result<T> {
    guard_off_ui();
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "this host cannot browse SQLite databases",
    ))
}

impl Host for LocalHost {
    fn id(&self) -> HostId {
        HostId::LOCAL
    }

    fn host_metrics(&self) -> io::Result<HostMetrics> {
        guard_off_ui();
        match &self.metrics {
            Some(sample) => sample(),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "host metrics are unavailable on this transport",
            )),
        }
    }

    fn lyrel_usage(&self) -> io::Result<crate::host::lyrel_usage::LyrelUsage> {
        guard_off_ui();
        match &self.lyrel_usage {
            Some(sample) => sample(),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Lyrel usage is unavailable on this transport",
            )),
        }
    }

    fn has_lyrel_usage(&self) -> bool {
        self.lyrel_usage.is_some()
    }

    fn host_procs(&self) -> io::Result<crate::daemon::protocol::HostProcs> {
        guard_off_ui();
        let Some(sampler) = self.host_procs else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "host processes are unavailable on this Host",
            ));
        };
        sampler()
    }

    fn has_host_procs(&self) -> bool {
        self.host_procs.is_some()
    }

    fn host_end_process(
        &self,
        target: crate::daemon::protocol::ProcIdentity,
    ) -> io::Result<crate::daemon::protocol::EndProcessOutcome> {
        guard_off_ui();
        let Some(handler) = self.host_end_process else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "host process termination is unavailable on this Host",
            ));
        };
        handler(target)
    }

    fn disk_usage(&self, dir: &Path) -> io::Result<DiskUsage> {
        guard_off_ui();
        self.disk.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "disk usage is unavailable on this transport",
            )
        })?(dir)
    }

    fn os(&self) -> Option<&str> {
        Some(std::env::consts::OS)
    }

    fn separator(&self) -> char {
        std::path::MAIN_SEPARATOR
    }

    fn join(&self, dir: &Path, name: &str) -> PathBuf {
        dir.join(name)
    }

    fn is_absolute(&self, p: &Path) -> bool {
        p.is_absolute()
    }

    fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
        guard_off_ui();
        Ok(self.list(dir, root)?.into_iter().map(|(e, _)| e).collect())
    }

    fn stat(&self, p: &Path) -> io::Result<Meta> {
        guard_off_ui();
        let lmd = fs::symlink_metadata(p)?;
        let is_symlink = lmd.file_type().is_symlink();
        #[cfg(windows)]
        let is_symlink = is_symlink || is_reparse_point(&lmd);
        let md = if is_symlink { fs::metadata(p)? } else { lmd };
        Ok(Meta {
            is_dir: md.is_dir(),
            is_symlink,
            len: md.len(),
            mtime: md.modified().ok().map(MTime::from_system_time),
            readonly: md.permissions().readonly(),
        })
    }

    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        guard_off_ui();
        let md = fs::metadata(p)?;
        if md.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", p.display()),
            ));
        }
        if !md.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", p.display()),
            ));
        }
        if md.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!(
                    "{} is {} bytes, over the {max_bytes} limit",
                    p.display(),
                    md.len()
                ),
            ));
        }
        fs::read(p)
    }

    fn open_read(&self, p: &Path) -> io::Result<Box<dyn HostRead>> {
        guard_off_ui();
        // Windows refuses to open a directory without backup semantics, so the
        // kind check comes before the open, exactly as in `read_file`.
        let lmd = fs::metadata(p)?;
        if lmd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", p.display()),
            ));
        }
        if !lmd.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", p.display()),
            ));
        }
        // Take the write-notification lease before the data handle is opened,
        // so no write can land between the version being recorded and the
        // guarantee starting. A volume that cannot grant one gets an honest
        // "unavailable", never a timestamp that only looks unchanged.
        let Some(lease) = ReadLease::acquire(p)? else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} cannot be held stable for a versioned read: this volume or path grants no read lease",
                    p.display()
                ),
            ));
        };
        let file = fs::File::open(p)?;
        let md = file.metadata()?;
        if md.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", p.display()),
            ));
        }
        if !md.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", p.display()),
            ));
        }
        let Some(version) = FileVersion::of_open_file(&file)? else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} is on a volume that reports no change time, so one read version cannot be proven",
                    p.display()
                ),
            ));
        };
        if lease.broke() {
            return Err(super::read::file_changed(format!(
                "{} changed while it was being opened",
                p.display()
            )));
        }
        if !version.matches_path(p)? {
            return Err(super::read::file_changed(format!(
                "{} was replaced while it was being opened",
                p.display()
            )));
        }
        let lmd = fs::symlink_metadata(p)?;
        let is_symlink = lmd.file_type().is_symlink();
        #[cfg(windows)]
        let is_symlink = is_symlink || is_reparse_point(&lmd);
        Ok(Box::new(LocalRead {
            path: p.to_path_buf(),
            file,
            lease,
            version,
            meta: Meta {
                is_dir: false,
                is_symlink,
                len: md.len(),
                mtime: md.modified().ok().map(MTime::from_system_time),
                readonly: md.permissions().readonly(),
            },
            offset: 0,
        }))
    }

    fn open_read_validated(
        &self,
        p: &Path,
        if_none_match: Option<&str>,
    ) -> io::Result<super::ValidatedRead> {
        use sha2::{Digest as _, Sha256};
        use std::io::{Read as _, Seek as _, SeekFrom};

        guard_off_ui();
        let lmd = fs::metadata(p)?;
        if lmd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", p.display()),
            ));
        }
        if !lmd.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", p.display()),
            ));
        }
        let Some(lease) = ReadLease::acquire(p)? else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} cannot be held stable for a versioned read: this volume or path grants no read lease",
                    p.display()
                ),
            ));
        };
        let mut file = fs::File::open(p)?;
        let md = file.metadata()?;
        if md.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", p.display()),
            ));
        }
        if !md.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", p.display()),
            ));
        }
        let Some(version) = FileVersion::of_open_file(&file)? else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} is on a volume that reports no change time, so one read version cannot be proven",
                    p.display()
                ),
            ));
        };
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        if lease.broke() {
            return Err(super::read::file_changed(format!(
                "{} changed while its ETag was being computed",
                p.display()
            )));
        }
        if !version.matches_path(p)? {
            return Err(super::read::file_changed(format!(
                "{} was replaced while its ETag was being computed",
                p.display()
            )));
        }
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        let etag = super::transfer::strong_etag_from_digest(&hex);

        let lmd = fs::symlink_metadata(p)?;
        let is_symlink = lmd.file_type().is_symlink();
        #[cfg(windows)]
        let is_symlink = is_symlink || is_reparse_point(&lmd);
        let meta = Meta {
            is_dir: false,
            is_symlink,
            len: md.len(),
            mtime: md.modified().ok().map(MTime::from_system_time),
            readonly: md.permissions().readonly(),
        };

        if if_none_match.is_some_and(|cached| cached == etag) {
            return Ok(super::ValidatedRead::NotModified { meta, etag });
        }

        file.seek(SeekFrom::Start(0))?;
        Ok(super::ValidatedRead::Modified {
            reader: Box::new(LocalRead {
                path: p.to_path_buf(),
                file,
                lease,
                version,
                meta,
                offset: 0,
            }),
            etag,
        })
    }

    /// The real path behind `p`, in the spelling the rest of lyrel keys by.
    ///
    /// `fs::canonicalize` answers with the extended-length form on Windows —
    /// `\\?\C:\Users\x\repo` — which is a different `Prefix` component from
    /// the `C:\Users\x\repo` a shell, a pane cwd and `git` all report, and so
    /// compares unequal, hashes differently and fails `starts_with` against
    /// every one of them. `\\?\` is a Win32 API escape hatch rather than part
    /// of the path's identity, so it comes off here, at the one boundary that
    /// produces it. What the call is actually *for* — resolving a junction, a
    /// `subst` drive, an 8.3 short name or a symlink — is untouched. See
    /// [`crate::core::path_spelling`].
    fn sqlite_open(
        &self,
        path: &Path,
        cancel: &crate::host::sqlite::SqliteCancel,
    ) -> io::Result<crate::host::sqlite::SqliteOpened> {
        guard_off_ui();
        match &self.sqlite {
            Some(engine) => engine.open(path, cancel),
            None => sqlite_unsupported(),
        }
    }

    fn sqlite_columns(
        &self,
        view: u64,
        table: &str,
        cancel: &crate::host::sqlite::SqliteCancel,
    ) -> io::Result<crate::host::sqlite::SqliteColumns> {
        guard_off_ui();
        match &self.sqlite {
            Some(engine) => engine.columns(view, table, cancel),
            None => sqlite_unsupported(),
        }
    }

    fn sqlite_count(
        &self,
        view: u64,
        query: &crate::host::sqlite::SqliteQuery,
        cancel: &crate::host::sqlite::SqliteCancel,
    ) -> io::Result<u64> {
        guard_off_ui();
        match &self.sqlite {
            Some(engine) => engine.count(view, query, cancel),
            None => sqlite_unsupported(),
        }
    }

    fn sqlite_page(
        &self,
        view: u64,
        query: &crate::host::sqlite::SqliteQuery,
        cancel: &crate::host::sqlite::SqliteCancel,
    ) -> io::Result<crate::host::sqlite::SqlitePage> {
        guard_off_ui();
        match &self.sqlite {
            Some(engine) => engine.page(view, query, cancel),
            None => sqlite_unsupported(),
        }
    }

    fn sqlite_value(
        &self,
        view: u64,
        query: &crate::host::sqlite::SqliteQuery,
        cell: crate::host::sqlite::SqliteCellRead,
        cancel: &crate::host::sqlite::SqliteCancel,
    ) -> io::Result<crate::host::sqlite::SqliteValue> {
        guard_off_ui();
        match &self.sqlite {
            Some(engine) => engine.value(view, query, cell, cancel),
            None => sqlite_unsupported(),
        }
    }

    fn sqlite_close(&self, view: u64) {
        if let Some(engine) = &self.sqlite {
            engine.close(view);
        }
    }

    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        guard_off_ui();
        Ok(crate::core::path_spelling::local_spelling_buf(
            fs::canonicalize(p)?,
        ))
    }

    fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        guard_off_ui();
        fs::read_link(p)
    }

    fn search(
        &self,
        roots: &[PathBuf],
        query: &str,
        limit: usize,
        max_dirs: usize,
        show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        guard_off_ui();
        let needle = query.to_lowercase();
        let mut out: Vec<SearchHit> = Vec::new();
        let mut visited = 0usize;
        for root in roots {
            let mut queue: VecDeque<PathBuf> = VecDeque::from([root.clone()]);
            while let Some(dir) = queue.pop_front() {
                if out.len() >= limit || visited >= max_dirs {
                    break;
                }
                visited += 1;
                let Ok(entries) = self.list(&dir, Some(root)) else {
                    continue;
                };
                for (e, path) in entries {
                    if !show_hidden && (e.ignored || e.name.starts_with('.')) {
                        continue;
                    }
                    if e.is_dir {
                        queue.push_back(path.clone());
                    }
                    if e.name.to_lowercase().contains(&needle) {
                        out.push(SearchHit {
                            name: e.name,
                            path,
                            is_dir: e.is_dir,
                            ignored: e.ignored,
                        });
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &ContentQuery,
        limits: &ContentLimits,
    ) -> io::Result<ContentResults> {
        guard_off_ui();
        crate::host::content_search::search(roots, query, limits)
    }

    /// Replaces `p` with `bytes` atomically where it can, so a crash, a full
    /// disk or a killed process halfway through a save leaves either the old
    /// file or the new one and never a truncated mix — see [`write_replacing`]
    /// for when it cannot and writes in place instead.
    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        guard_off_ui();
        write_replacing(p, bytes, &mut |f| io::Write::write_all(f, bytes))?;
        self.stat(p)
    }

    /// Locks the underlying file, so aliases and separate desktop/server
    /// processes enter the same critical section. Keeping this inode also
    /// preserves permissions, ownership, and every link. These in-place writes
    /// have no crash-atomic replacement guarantee. External programs that do
    /// not participate in this lock may still change the path or its contents.
    fn write_document(
        &self,
        path: &Path,
        bytes: &[u8],
        baseline: WriteBaseline,
    ) -> io::Result<DocumentWrite> {
        use sha2::{Digest as _, Sha256};

        guard_off_ui();
        let version = DocumentVersion::of_bytes(bytes);
        loop {
            let metadata = match self.stat(path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if matches!(baseline, WriteBaseline::Version(_)) {
                        return Ok(DocumentWrite::Conflict { mtime: None });
                    }
                    let mut file = match fs::File::options().write(true).create_new(true).open(path)
                    {
                        Ok(file) => file,
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            // A dangling symlink also returns AlreadyExists, and
                            // must never be replaced or repeatedly retried.
                            if let Err(missing) = fs::metadata(path) {
                                return Err(missing);
                            }
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    file.lock()?;
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    sync_parent_dir(path);
                    return Ok(DocumentWrite::Saved {
                        version,
                        mtime: file
                            .metadata()?
                            .modified()
                            .ok()
                            .map(MTime::from_system_time),
                    });
                }
                Err(error) => return Err(error),
            };
            if matches!(baseline, WriteBaseline::Missing) {
                return Ok(DocumentWrite::Conflict {
                    mtime: metadata.mtime,
                });
            }
            if !fs::metadata(path)?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "document target is not a regular file",
                ));
            }
            let mut file = fs::File::options().read(true).write(true).open(path)?;
            file.lock()?;
            let metadata = file.metadata()?;
            let mtime = metadata.modified().ok().map(MTime::from_system_time);
            let opened = FileVersion::of_open_file(&file)?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "document target has no verifiable file identity",
                )
            })?;
            if let WriteBaseline::Version(expected) = baseline {
                if metadata.len() != expected.len {
                    return Ok(DocumentWrite::Conflict { mtime });
                }
                let mut digest = Sha256::new();
                let mut limited = (&mut file).take(expected.len.saturating_add(1));
                let mut len = 0;
                let mut buffer = [0; 64 * 1024];
                loop {
                    let size = limited.read(&mut buffer)?;
                    if size == 0 {
                        break;
                    }
                    digest.update(&buffer[..size]);
                    len += size as u64;
                }
                let observed = DocumentVersion {
                    len,
                    sha256: digest.finalize().into(),
                };
                if observed != expected {
                    return Ok(DocumentWrite::Conflict { mtime });
                }
            }
            if !opened.matches_path(path)? {
                return Ok(DocumentWrite::Conflict {
                    mtime: self.stat(path).ok().and_then(|meta| meta.mtime),
                });
            }
            file.rewind()?;
            file.write_all(bytes)?;
            file.set_len(bytes.len() as u64)?;
            file.sync_all()?;
            return Ok(DocumentWrite::Saved {
                version,
                mtime: file
                    .metadata()?
                    .modified()
                    .ok()
                    .map(MTime::from_system_time),
            });
        }
    }

    fn open_write(&self, p: &Path) -> io::Result<Box<dyn HostWrite>> {
        guard_off_ui();
        let existing = match fs::symlink_metadata(p) {
            Ok(md) => Some(md),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if let Some(md) = &existing {
            if md.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    format!("{} is a directory", p.display()),
                ));
            }
            if md.permissions().readonly() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{} is read-only", p.display()),
                ));
            }
        }
        let (tmp_path, tmp) = create_temp_beside_result(p)?;
        if let Some(md) = &existing
            && let Err(e) = tmp.set_permissions(md.permissions())
        {
            drop(tmp);
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        Ok(Box::new(LocalWrite {
            target: p.to_path_buf(),
            tmp_path,
            file: Some(tmp),
            finished: false,
        }))
    }

    fn copy_path(&self, from: &Path, to: &Path) -> io::Result<()> {
        guard_off_ui();
        if from == to || to.starts_with(from) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot copy {} into {}", from.display(), to.display()),
            ));
        }
        if let (Ok(canon_from), Some(to_parent)) = (fs::canonicalize(from), to.parent())
            && let Ok(canon_parent) = fs::canonicalize(to_parent)
            && (canon_parent == canon_from || canon_parent.starts_with(&canon_from))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot copy {} into {}", from.display(), to.display()),
            ));
        }
        copy_local_tree(from, to, 0)
    }

    fn create_file_new(&self, p: &Path) -> io::Result<()> {
        guard_off_ui();
        fs::File::create_new(p).map(|_| ())
    }

    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        guard_off_ui();
        if recursive {
            fs::create_dir_all(p)
        } else {
            fs::create_dir(p)
        }
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        guard_off_ui();
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", to.display()),
            ));
        }
        fs::rename(from, to)
    }

    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        guard_off_ui();
        let md = fs::symlink_metadata(p)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // Directory symlinks may not report Metadata::is_dir(), whereas
            // junctions do. Both carry DIRECTORY | REPARSE_POINT, so inspect
            // the raw attributes and unlink without traversing the target.
            if md.file_attributes() & 0x410 == 0x410 {
                return fs::remove_dir(p);
            }
        }
        if md.is_dir() {
            if recursive {
                fs::remove_dir_all(p)
            } else {
                fs::remove_dir(p)
            }
        } else {
            fs::remove_file(p)
        }
    }

    fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
        guard_off_ui();
        Ok(p.ancestors()
            .find(|a| a.join(".git").exists())
            .map(Path::to_path_buf))
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        guard_off_ui();
        git::git_output_with_env(cwd, args, &no_prompt_env())
    }

    fn git_blob(&self, cwd: &Path, spec: &str, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
        guard_off_ui();
        // `cat-file blob`, not `show`: no commit or tag decoration, and the
        // stream stops at the budget instead of buffering whatever the object
        // happens to be. Bytes are accumulated only up to `max_bytes`; one
        // extra chunk is never kept.
        let mut bytes = Vec::new();
        let mut over_budget = false;
        let status = git::git_stream(cwd, &["cat-file", "blob", spec], |chunk| {
            if bytes.len() as u64 + chunk.len() as u64 > max_bytes {
                over_budget = true;
                return false;
            }
            bytes.extend_from_slice(chunk);
            true
        })?;
        if over_budget {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("{spec} is over the {max_bytes}-byte limit"),
            ));
        }
        if status == Some(0) {
            return Ok(Some(bytes));
        }
        // A failed `cat-file` is usually git's own "this side does not
        // exist": an added, deleted, initial-commit or non-blob entry. The
        // exit code alone cannot say that, though — a repository-level
        // failure (not a git repository, an unreadable object store) fails
        // the same way, and calling that "missing" would draw the side as
        // empty. `rev-parse --verify --quiet` answers 1 for a name that
        // does not resolve and fails only when the repository itself
        // cannot be read — no localized stderr parsing.
        let read_error = |status: Option<i32>, stderr: &[u8]| {
            let detail = String::from_utf8_lossy(stderr);
            let detail = detail.trim();
            io::Error::other(if detail.is_empty() {
                format!("git could not read {spec} (exit {status:?})")
            } else {
                format!("git could not read {spec}: {detail}")
            })
        };
        let probe = self.git(
            cwd,
            &["rev-parse", "--verify", "--quiet", "--end-of-options", spec],
        )?;
        match probe.status {
            Some(1) => return Ok(None),
            Some(0) => {}
            other => return Err(read_error(other, &probe.stderr)),
        }
        // The name resolves, so the failed read was of the object itself.
        // Only a non-blob is a side Git defines as absent; a blob that
        // cannot be read is corrupt, not empty.
        let kind = self.git(cwd, &["cat-file", "-t", spec])?;
        match kind.status {
            Some(0) if String::from_utf8_lossy(&kind.stdout).trim() == "blob" => Err(
                io::Error::other(format!("git could not read the blob {spec}")),
            ),
            Some(0) => Ok(None),
            other => Err(read_error(other, &kind.stderr)),
        }
    }

    fn repo_head(&self, cwd: &Path) -> Option<Option<git::head::RepoHead>> {
        guard_off_ui();
        Some(git::head::read_head(cwd))
    }

    fn git_lines(
        &self,
        cwd: &Path,
        args: &[&str],
        on_line: &mut dyn FnMut(&str),
    ) -> io::Result<Option<i32>> {
        guard_off_ui();
        let mut split = git::LineSplitter::default();
        let code = git::git_stream(cwd, args, |chunk| {
            split.push(chunk, &mut *on_line);
            true
        })?;
        split.finish(&mut *on_line);
        Ok(code)
    }

    fn shells(&self) -> io::Result<ShellInventory> {
        guard_off_ui();
        Ok(crate::core::shells::inventory())
    }

    fn agent_environment(&self) -> io::Result<std::collections::BTreeMap<String, String>> {
        guard_off_ui();
        Ok(crate::host::local_agent_environment())
    }

    fn agent_sessions(&self, directory: Option<&Path>) -> io::Result<Vec<PastSession>> {
        guard_off_ui();
        Ok(crate::core::agent_history::scan(
            &(self.history_roots)()?,
            directory,
        ))
    }

    fn watch(&self, dirs: &[PathBuf]) -> io::Result<WatchSub> {
        guard_off_ui();
        local_watch(dirs, Arc::clone(&self.gitignore))
    }

    fn supports_lsp_process(&self) -> bool {
        true
    }

    fn resolve_executable(&self, program: &str) -> io::Result<Option<PathBuf>> {
        guard_off_ui();
        crate::host::stdio::resolve_local_executable(program)
    }

    fn spawn_stdio(
        &self,
        spec: crate::host::StdioProcessSpec,
    ) -> io::Result<crate::host::StdioProcessHandle> {
        guard_off_ui();
        crate::host::stdio::spawn_local_stdio(spec)
    }
}

/// Writes `bytes` to `p` by filling a hidden sibling temp file and renaming it
/// over `p`, which is what makes a save atomic: `fs::write` truncates first, so
/// anything that stops it before the last byte lands destroys the user's file.
///
/// A rename swaps in a new inode, though, and that is not always invisible.
/// Wherever it would change something the user can see, this writes in place
/// exactly as `fs::write` did and gives up atomicity instead:
///
/// - `p` is not a regular file. A symlink must keep pointing where it points
///   and have its target written, not be replaced by a plain file; a
///   directory or a FIFO has to fail or be written the way it always was.
/// - `p` is read-only. The rename only needs the directory to be writable, so
///   it would quietly overwrite a file its owner protected; writing in place
///   fails with the same `PermissionDenied` it always did.
/// - (Unix) `p` has more than one hard link. The other names would keep the
///   old content, while an in-place write reaches all of them.
/// - (Unix) `p` belongs to another user. The new file would belong to us, so
///   a root-run save of someone else's file would hand it to root.
/// - The temp file cannot be created, typically because the directory is not
///   writable while the file is. If the directory is missing altogether the
///   in-place write fails too, with the same `NotFound` as before.
///
/// `fill` writes the content into the temp file; it is a parameter only so the
/// tests can make it fail halfway.
fn write_replacing(
    p: &Path,
    bytes: &[u8],
    fill: &mut dyn FnMut(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let existing = match fs::symlink_metadata(p) {
        Ok(md) => Some(md),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if existing
        .as_ref()
        .is_some_and(|md| !replace_is_invisible(md))
    {
        return fs::write(p, bytes);
    }
    let Some((tmp_path, mut tmp)) = create_temp_beside(p) else {
        return fs::write(p, bytes);
    };
    // From here on every early return must take the temp file with it, or a
    // failed save would litter the user's directory with `.lyrel-….tmp` files.
    let staged = (|| {
        // A new file keeps the umask-derived mode it was created with, which
        // is what `fs::write` would have given it; an existing one keeps its
        // own.
        if let Some(md) = &existing {
            tmp.set_permissions(md.permissions())?;
        }
        fill(&mut tmp)?;
        // Without this the rename can reach the disk before the data does,
        // and a power cut leaves an empty file under the old name.
        tmp.sync_all()
    })();
    drop(tmp);
    // Staging failed — a full disk, say. The original is untouched and must
    // stay that way: writing it in place now would truncate it into exactly
    // the half-written file this function exists to prevent.
    if let Err(e) = staged {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, p) {
        let _ = fs::remove_file(&tmp_path);
        // Windows refuses to rename over a file another program holds open,
        // where the in-place write it used to get succeeds, so there a failed
        // swap is not yet a failed save. Only the swap: the content was just
        // written out in full, so the disk has room for it.
        #[cfg(not(unix))]
        {
            let _ = e;
            return fs::write(p, bytes);
        }
        #[cfg(unix)]
        return Err(e);
    }
    sync_parent_dir(p);
    Ok(())
}

/// Whether swapping a new inode in for the file `md` describes would go
/// unnoticed — see [`write_replacing`] for why each of these matters.
fn replace_is_invisible(md: &fs::Metadata) -> bool {
    if !md.file_type().is_file() || md.permissions().readonly() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` takes nothing, touches no memory and cannot fail.
        let euid = unsafe { libc::geteuid() };
        // Being the owner, the owner's write bit is the one that decides
        // whether an in-place write is allowed; `readonly` above only catches
        // a file with no write bit at all.
        md.nlink() == 1 && md.uid() == euid && md.mode() & 0o200 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Creates a fresh hidden file next to `p` to stage its new content in. It has
/// to be in the same directory, since a rename across filesystems is not
/// atomic (and fails outright), and it must be new, so two saves racing each
/// other — or a leftover from a crash — can never share one.
fn create_temp_beside(p: &Path) -> Option<(PathBuf, fs::File)> {
    create_temp_beside_result(p).ok()
}

fn create_temp_beside_result(p: &Path) -> io::Result<(PathBuf, fs::File)> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = p.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no parent directory", p.display()),
        )
    })?;
    let name = p
        .file_name()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} has no file name", p.display()),
            )
        })?
        .to_string_lossy();
    let mut last_err = None;
    for _ in 0..8 {
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dir.join(format!(".{name}.lyrel-{}-{n}.tmp", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a temporary staging file",
        )
    }))
}

const MAX_COPY_DEPTH: usize = 64;

fn copy_local_tree(from: &Path, to: &Path, depth: usize) -> io::Result<()> {
    if depth > MAX_COPY_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("directory nesting exceeded {MAX_COPY_DEPTH} levels"),
        ));
    }
    let meta = fs::metadata(from)?;
    if !meta.is_dir() {
        if is_wsl_share(to) {
            let mut src = fs::File::open(from)?;
            let mut dst = fs::File::create(to)?;
            io::copy(&mut src, &mut dst)?;
            return Ok(());
        }
        fs::copy(from, to)?;
        return Ok(());
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let child_to = to.join(entry.file_name());
        copy_local_tree(&entry.path(), &child_to, depth + 1)?;
    }
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(to, meta.permissions());
    }
    Ok(())
}

struct LocalWrite {
    target: PathBuf,
    tmp_path: PathBuf,
    file: Option<fs::File>,
    finished: bool,
}

impl HostWrite for LocalWrite {
    fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
        guard_off_ui();
        if bytes.len() as u64 > SEGMENT_BYTES_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "a write segment must be at most {SEGMENT_BYTES_MAX} bytes, not {}",
                    bytes.len()
                ),
            ));
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "write session is already closed",
            ));
        };
        if !bytes.is_empty() {
            file.write_all(bytes)?;
        }
        Ok(())
    }

    fn commit(mut self: Box<Self>) -> io::Result<Meta> {
        guard_off_ui();
        self.finished = true;
        let Some(file) = self.file.take() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "write session is already closed",
            ));
        };
        if let Err(e) = file.sync_all() {
            drop(file);
            let _ = fs::remove_file(&self.tmp_path);
            return Err(e);
        }
        drop(file);
        if let Err(e) = fs::rename(&self.tmp_path, &self.target) {
            let _ = fs::remove_file(&self.tmp_path);
            return Err(e);
        }
        sync_parent_dir(&self.target);
        let lmd = fs::symlink_metadata(&self.target)?;
        let is_symlink = lmd.file_type().is_symlink();
        #[cfg(windows)]
        let is_symlink = is_symlink || is_reparse_point(&lmd);
        let md = fs::metadata(&self.target)?;
        Ok(Meta {
            is_dir: md.is_dir(),
            is_symlink,
            len: md.len(),
            mtime: md.modified().ok().map(MTime::from_system_time),
            readonly: md.permissions().readonly(),
        })
    }

    fn cancel(mut self: Box<Self>) {
        self.finished = true;
        self.file = None;
        let _ = fs::remove_file(&self.tmp_path);
    }
}

impl Drop for LocalWrite {
    fn drop(&mut self) {
        if !self.finished {
            self.file = None;
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

/// Flushes the directory entry the rename just changed, so the new name
/// survives a power cut too. Best effort: the content is already safe on disk,
/// and not every filesystem lets a directory be opened or synced.
fn sync_parent_dir(p: &Path) {
    #[cfg(unix)]
    if let Some(dir) = p.parent()
        && let Ok(d) = fs::File::open(dir)
    {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = p;
}

#[derive(Default)]
struct WatchedDirs {
    by_canonical: HashMap<PathBuf, PathBuf>,
    given: HashSet<PathBuf>,
}

impl WatchedDirs {
    fn translate(&self, p: &Path) -> Option<PathBuf> {
        if let Some(parent) = p.parent()
            && let Some(given) = self.by_canonical.get(parent)
        {
            return match p.file_name() {
                Some(name) => Some(given.join(name)),
                None => Some(given.clone()),
            };
        }
        self.by_canonical.get(p).cloned()
    }
}

struct LocalWatch {
    inner: Mutex<LocalWatchInner>,
    batch_tx: smol::channel::Sender<Vec<PathBuf>>,
}

impl Drop for LocalWatch {
    fn drop(&mut self) {
        self.batch_tx.close();
    }
}

struct LocalWatchInner {
    watcher: notify::RecommendedWatcher,
    /// The directories no change notification ever arrives for, re-read on a
    /// timer instead. Made the first time one is watched: most sessions never
    /// open a WSL tree, and an idle poller is still a thread.
    poller: Option<notify::PollWatcher>,
    handler: RawHandler,
    dirs: Arc<Mutex<WatchedDirs>>,
}

type RawHandler = Arc<dyn Fn(notify::Result<notify::Event>) + Send + Sync>;

/// Whether `dir` is on a WSL distro's `\\wsl$` (or `\\wsl.localhost`) share.
///
/// The share's redirector takes a `ReadDirectoryChangesW` and then never
/// reports anything, so a watch there looks healthy and is deaf: a file the
/// shell in the distro removes stays in the tree for good (#942). Nor does it
/// keep an NTFS alternate data stream as one: `Zone.Identifier` lands as a
/// file of its own named `name:Zone.Identifier`.
pub fn is_wsl_share(dir: &Path) -> bool {
    let s = dir.to_string_lossy().to_ascii_lowercase();
    let s = match s.strip_prefix(r"\\?\unc\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s,
    };
    s.starts_with(r"\\wsl$\") || s.starts_with(r"\\wsl.localhost\")
}

impl LocalWatchInner {
    fn watcher_for(&mut self, dir: &Path) -> &mut dyn Watcher {
        if !is_wsl_share(dir) {
            return &mut self.watcher;
        }
        if self.poller.is_none() {
            let handler = Arc::clone(&self.handler);
            let config = notify::Config::default().with_poll_interval(WSL_POLL_INTERVAL);
            match notify::PollWatcher::new(move |res| handler(res), config) {
                Ok(poller) => self.poller = Some(poller),
                Err(e) => log::warn!("watch: no poller for {}: {e}", dir.display()),
            }
        }
        match &mut self.poller {
            Some(poller) => poller,
            None => &mut self.watcher,
        }
    }
}

impl WatchHandle for LocalWatch {
    fn set_dirs(&self, dirs: &[PathBuf]) -> io::Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let want: HashSet<PathBuf> = dirs.iter().cloned().collect();
        let dirs = Arc::clone(&inner.dirs);
        let mut set = dirs.lock().unwrap_or_else(|e| e.into_inner());

        for gone in set.given.difference(&want) {
            let _ = inner.watcher_for(gone).unwatch(gone);
        }
        let added: Vec<PathBuf> = want.difference(&set.given).cloned().collect();
        set.by_canonical.clear();
        for d in &added {
            let _ = inner.watcher_for(d).watch(d, RecursiveMode::NonRecursive);
        }
        for d in &want {
            let canon = fs::canonicalize(d).unwrap_or_else(|_| d.clone());
            set.by_canonical.insert(canon, d.clone());
            set.by_canonical.insert(d.clone(), d.clone());
        }
        set.given = want;
        Ok(())
    }
}

fn local_watch(dirs: &[PathBuf], gitignore: Arc<Mutex<GitignoreChain>>) -> io::Result<WatchSub> {
    let (raw_tx, raw_rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let (batch_tx, batch_rx) = smol::channel::unbounded::<Vec<PathBuf>>();
    let watched: Arc<Mutex<WatchedDirs>> = Arc::new(Mutex::new(WatchedDirs::default()));

    // Shared by the notifying watcher and the poller, so a batch coalesces
    // events from both the same way.
    let handler: RawHandler = Arc::new(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && !ev.paths.is_empty()
            && crate::host::is_content_change(&ev.kind)
        {
            let _ = raw_tx.send(ev.paths);
        }
    });
    let watcher = notify::recommended_watcher({
        let handler = Arc::clone(&handler);
        move |res| handler(res)
    })
    .map_err(notify_to_io)?;

    let handle = LocalWatch {
        inner: Mutex::new(LocalWatchInner {
            watcher,
            poller: None,
            handler,
            dirs: Arc::clone(&watched),
        }),
        batch_tx: batch_tx.clone(),
    };
    handle.set_dirs(dirs)?;

    std::thread::Builder::new()
        .name("lyrel-host-watch".into())
        .spawn(move || coalesce(raw_rx, batch_tx, watched, gitignore))
        .map_err(|e| io::Error::other(format!("watch thread: {e}")))?;

    Ok(WatchSub::new(batch_rx, Box::new(handle)))
}

fn coalesce(
    raw_rx: std::sync::mpsc::Receiver<Vec<PathBuf>>,
    batch_tx: smol::channel::Sender<Vec<PathBuf>>,
    watched: Arc<Mutex<WatchedDirs>>,
    gitignore: Arc<Mutex<GitignoreChain>>,
) {
    loop {
        let Ok(first) = raw_rx.recv() else { return };
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut batch: Vec<PathBuf> = Vec::new();
        let take = |paths: Vec<PathBuf>, batch: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>| {
            let set = watched.lock().unwrap_or_else(|e| e.into_inner());
            for p in paths {
                if let Some(translated) = set.translate(&p)
                    && seen.insert(translated.clone())
                {
                    batch.push(translated);
                }
            }
        };
        take(first, &mut batch, &mut seen);

        let deadline = Instant::now() + COALESCE_WINDOW;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match raw_rx.recv_timeout(left) {
                Ok(paths) => take(paths, &mut batch, &mut seen),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    if !batch.is_empty() {
                        let _ = batch_tx.send_blocking(batch);
                    }
                    return;
                }
            }
        }

        if batch.is_empty() {
            continue;
        }
        if batch
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == ".gitignore"))
        {
            gitignore.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        if batch_tx.send_blocking(batch).is_err() {
            return;
        }
    }
}

/// One opened local file, bound to the version observed at open.
struct LocalRead {
    path: PathBuf,
    file: fs::File,
    /// The platform's write notification for this file; `FileVersion` alone
    /// cannot see two writes inside one timestamp tick, nor a restored mtime.
    lease: ReadLease,
    version: FileVersion,
    meta: Meta,
    offset: u64,
}

impl HostRead for LocalRead {
    fn meta(&self) -> Meta {
        self.meta
    }

    fn read_segment(&mut self, max_bytes: u64) -> io::Result<Vec<u8>> {
        guard_off_ui();
        if max_bytes == 0 || max_bytes > SEGMENT_BYTES_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a read segment must be 1..={SEGMENT_BYTES_MAX} bytes, not {max_bytes}"),
            ));
        }
        let remaining = self.meta.len.saturating_sub(self.offset);
        if remaining == 0 {
            return Ok(Vec::new());
        }
        self.verify()?;
        let want = usize::try_from(max_bytes.min(remaining)).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a read segment does not fit this platform's address space",
            )
        })?;
        let mut bytes = vec![0u8; want];
        let mut read = 0usize;
        while read < want {
            match self.file.read(&mut bytes[read..]) {
                Ok(0) => break,
                Ok(count) => read += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        if read != want {
            return Err(super::read::file_changed(format!(
                "{} ended {} bytes into a segment it reported as {}",
                self.path.display(),
                read,
                want
            )));
        }
        // The bytes and the version must still agree after the read, not only
        // before it: a write that lands inside this segment is a mixed version.
        self.verify()?;
        bytes.truncate(read);
        self.offset += read as u64;
        Ok(bytes)
    }
}

impl LocalRead {
    fn verify(&self) -> io::Result<()> {
        // The lease is the version proof: a break cannot be hidden by two
        // writes sharing a clock tick, and restoring mtime does not undo it.
        if self.lease.broke() {
            return Err(super::read::file_changed(format!(
                "{} changed while it was being read",
                self.path.display()
            )));
        }
        let version = FileVersion::of_open_file(&self.file)?.ok_or_else(|| {
            super::read::file_changed(format!(
                "{} stopped reporting a change time while it was being read",
                self.path.display()
            ))
        })?;
        if version != self.version {
            return Err(super::read::file_changed(format!(
                "{} changed while it was being read",
                self.path.display()
            )));
        }
        if !self.version.matches_path(&self.path)? {
            return Err(super::read::file_changed(format!(
                "{} was replaced while it was being read",
                self.path.display()
            )));
        }
        Ok(())
    }
}

fn notify_to_io(e: notify::Error) -> io::Error {
    match e.kind {
        notify::ErrorKind::Io(io) => io,
        other => io::Error::other(format!("watch: {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::sqlite::SqliteCancel;

    #[test]
    fn document_writer_compares_complete_bytes_and_preserves_links() {
        use crate::host::{DocumentVersion, DocumentWrite, WriteBaseline};

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        let alias = dir.path().join("alias");
        let first = LocalHost::new();
        let second = LocalHost::new();
        let baseline = WriteBaseline::Version(DocumentVersion::of_bytes(b"base"));
        for (winner, loser, winning_path, losing_path) in [
            (&first, &second, &file, &alias),
            (&second, &first, &alias, &file),
        ] {
            fs::write(&file, b"base").unwrap();
            if !alias.exists() {
                fs::hard_link(&file, &alias).unwrap();
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
            }
            let original = fs::metadata(&file).unwrap();
            let DocumentWrite::Saved { version, .. } = winner
                .write_document(winning_path, b"mine", baseline)
                .unwrap()
            else {
                panic!("the first writer should save");
            };
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(original.modified().unwrap())
                .unwrap();
            assert!(matches!(
                loser
                    .write_document(losing_path, b"theirs", baseline)
                    .unwrap(),
                DocumentWrite::Conflict { .. }
            ));
            assert_eq!(fs::read(&file).unwrap(), b"mine");
            assert_eq!(fs::read(&alias).unwrap(), b"mine");
            assert!(matches!(
                loser
                    .write_document(losing_path, b"again", WriteBaseline::Version(version))
                    .unwrap(),
                DocumentWrite::Saved { .. }
            ));
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt as _;
                let saved = fs::metadata(&file).unwrap();
                assert_eq!(
                    (saved.mode(), saved.uid(), saved.gid(), saved.ino()),
                    (
                        original.mode(),
                        original.uid(),
                        original.gid(),
                        original.ino()
                    )
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn junction_read_link_and_unlink_preserve_targets_and_real_copies() {
        fn junction(target: &Path, link: &Path) {
            let mut cmd = std::process::Command::new("cmd");
            cmd.args(["/D", "/C", "mklink", "/J"]).arg(link).arg(target);
            crate::core::proc::hide_console(&mut cmd);
            let output = cmd
                .output()
                .expect("create isolated junction without symlink privilege");
            assert!(
                output.status.success(),
                "mklink /J failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        let temp = tempfile::tempdir().unwrap();
        let host = LocalHost::new();
        let shared = temp.path().join("shared");
        let other = temp.path().join("other");
        let copy = temp.path().join("real-copy");
        for (dir, body) in [
            (&shared, b"shared"),
            (&other, b"other!"),
            (&copy, b"copied"),
        ] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("SKILL.md"), body).unwrap();
        }
        let unrelated = temp.path().join("different-target");
        junction(&other, &unrelated);
        for recursive in [false, true] {
            let link = temp
                .path()
                .join(if recursive { "recursive" } else { "unlink" });
            junction(&shared, &link);
            let raw = host.read_link(&link).unwrap();
            assert_eq!(crate::core::path_spelling::local_spelling_buf(raw), shared);
            let metadata = host.stat(&link).unwrap();
            assert!(metadata.is_dir && metadata.is_symlink);
            let entries = host.read_dir(temp.path(), None).unwrap();
            let entry = entries
                .iter()
                .find(|entry| entry.name == link.file_name().unwrap().to_string_lossy())
                .unwrap();
            assert!(entry.is_dir && entry.is_symlink);
            host.remove(&link, recursive).unwrap();
            assert_eq!(
                host.read_link(&link).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
            assert_eq!(fs::read(shared.join("SKILL.md")).unwrap(), b"shared");
            assert_eq!(fs::read(copy.join("SKILL.md")).unwrap(), b"copied");
            assert_eq!(fs::read(unrelated.join("SKILL.md")).unwrap(), b"other!");
            assert_eq!(
                crate::core::path_spelling::local_spelling_buf(host.read_link(&unrelated).unwrap()),
                other
            );
            assert!(host.read_link(&copy).is_err(), "a real copy is not a link");
        }
        host.remove(&unrelated, false).unwrap();

        let dangling = temp.path().join("dangling");
        let gone = temp.path().join("gone");
        fs::create_dir(&gone).unwrap();
        junction(&gone, &dangling);
        fs::remove_dir(&gone).unwrap();
        assert_eq!(
            crate::core::path_spelling::local_spelling_buf(host.read_link(&dangling).unwrap()),
            gone
        );
        host.remove(&dangling, true).unwrap();
        assert_eq!(
            host.read_link(&dangling).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_reads_reject_nonregular_entries_without_opening_them() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let host = LocalHost::new();
        assert_eq!(
            host.read_file(&path, 1024).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let fifo = temp.path().join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(
            host.read_file(&fifo, 1024).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn wsl_shares_are_polled_and_nothing_else_is() {
        for dir in [
            r"\\wsl$\Ubuntu\home\me",
            r"\\WSL$\Ubuntu",
            r"\\wsl.localhost\Ubuntu-24.04\mnt\c",
            r"\\?\UNC\wsl$\Ubuntu\home\me",
            r"\\?\UNC\wsl.localhost\Ubuntu\home",
        ] {
            assert!(is_wsl_share(Path::new(dir)), "{dir}");
        }
        for dir in [
            r"C:\Users\me",
            r"\\server\share\wsl$\x",
            r"\\wslhost\share",
            r"\\?\C:\Users\me",
            "/home/me",
        ] {
            assert!(!is_wsl_share(Path::new(dir)), "{dir}");
        }
    }

    #[test]
    fn sort_matches_the_file_trees_order() {
        let mut v: Vec<(Entry, PathBuf)> = ["main.rs", "Cargo.toml", ".gitignore", "src", "Zeta"]
            .iter()
            .map(|n| {
                (
                    Entry {
                        name: (*n).to_string(),
                        is_dir: *n == "src",
                        is_symlink: false,
                        ignored: false,
                    },
                    PathBuf::from(n),
                )
            })
            .collect();
        sort_entries(&mut v);
        let names: Vec<&str> = v.iter().map(|(e, _)| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["src", ".gitignore", "Cargo.toml", "main.rs", "Zeta"]
        );
    }

    #[test]
    fn shared_is_a_singleton() {
        assert!(Arc::ptr_eq(&LocalHost::shared(), &LocalHost::shared()));
        assert!(LocalHost::shared().id().is_local());
    }

    /// The C-free base constructor must not pretend to browse databases: the
    /// full Host's engine is injected by `lyrel-core`, and until then every
    /// sqlite method answers the `Host` trait's honest `Unsupported`.
    #[test]
    fn the_bare_base_reports_sqlite_browsing_as_unsupported() {
        let host = LocalHost::new();
        let cancel = SqliteCancel::default();
        let path = Path::new("any.sqlite");
        assert_eq!(
            host.sqlite_open(path, &cancel).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );

        let query = crate::host::sqlite::SqliteQuery::default();
        for result in [
            host.sqlite_columns(1, "t", &cancel).map(|_| ()),
            host.sqlite_count(1, &query, &cancel).map(|_| ()),
            host.sqlite_page(1, &query, &cancel).map(|_| ()),
            host.sqlite_value(
                1,
                &query,
                crate::host::sqlite::SqliteCellRead {
                    row: 0,
                    column: 0,
                    offset: 0,
                    max_bytes: 64,
                },
                &cancel,
            )
            .map(|_| ()),
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Unsupported);
        }

        // Closing an unknown view on a host with no engine stays the safe
        // non-blocking no-op the trait promises.
        host.sqlite_close(1);
    }

    /// The names in `dir`, sorted — for spotting a temp file a save left behind.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_save_replaces_the_file_and_leaves_nothing_beside_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("doc.txt");
        let h = LocalHost::new();
        h.write_file(&f, b"first, and longer").unwrap();
        #[cfg(unix)]
        let before = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&f).unwrap());
        let meta = h.write_file(&f, b"second").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"second");
        assert_eq!(meta.len, 6);
        assert_eq!(names_in(tmp.path()), vec!["doc.txt"]);
        #[cfg(unix)]
        assert_ne!(
            std::os::unix::fs::MetadataExt::ino(&fs::metadata(&f).unwrap()),
            before,
            "the save must swap in a new file rather than truncate the old one"
        );
    }

    #[test]
    fn a_new_file_is_created_like_fs_write_would() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("fresh.txt");
        let control = tmp.path().join("control.txt");
        fs::write(&control, b"").unwrap();
        LocalHost::new().write_file(&f, b"hello").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"hello");
        assert_eq!(
            fs::metadata(&f).unwrap().permissions(),
            fs::metadata(&control).unwrap().permissions(),
            "a new file takes the umask's mode, as `fs::write` gives it"
        );
        assert_eq!(names_in(tmp.path()), vec!["control.txt", "fresh.txt"]);
    }

    #[test]
    fn a_save_into_a_missing_directory_fails_and_creates_nothing() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("gone").join("doc.txt");
        let err = LocalHost::new().write_file(&f, b"x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
        assert!(names_in(tmp.path()).is_empty());
    }

    #[test]
    fn a_failed_save_keeps_the_old_file_and_cleans_up() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("doc.txt");
        fs::write(&f, b"precious").unwrap();
        let err = write_replacing(&f, b"new content", &mut |file| {
            io::Write::write_all(file, b"new")?;
            Err(io::Error::other("disk full"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "disk full");
        assert_eq!(fs::read(&f).unwrap(), b"precious");
        assert_eq!(names_in(tmp.path()), vec!["doc.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_save_keeps_the_files_mode() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("run.sh");
        fs::write(&f, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o750)).unwrap();
        LocalHost::new()
            .write_file(&f, b"#!/bin/sh\necho hi\n")
            .unwrap();
        assert_eq!(
            fs::metadata(&f).unwrap().permissions().mode() & 0o7777,
            0o750
        );
        assert_eq!(fs::read(&f).unwrap(), b"#!/bin/sh\necho hi\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_hard_linked_file_is_written_in_place_so_every_name_sees_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("doc.txt");
        let other = tmp.path().join("alias.txt");
        fs::write(&f, b"old").unwrap();
        fs::hard_link(&f, &other).unwrap();
        LocalHost::new().write_file(&f, b"new").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"new");
        assert_eq!(fs::read(&other).unwrap(), b"new");
        assert_eq!(names_in(tmp.path()), vec!["alias.txt", "doc.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_written_through_not_replaced() {
        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        fs::write(&target, b"old").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        LocalHost::new().write_file(&link, b"new").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(names_in(tmp.path()), vec!["link.txt", "real.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_file_still_refuses_the_save() {
        use std::os::unix::fs::PermissionsExt;
        // Root writes through any mode, so there is nothing to refuse.
        // SAFETY: `geteuid` takes nothing and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::TempDir::new().unwrap();
        let f = tmp.path().join("locked.txt");
        fs::write(&f, b"keep").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o444)).unwrap();
        let err = LocalHost::new().write_file(&f, b"clobber").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        assert_eq!(fs::read(&f).unwrap(), b"keep");
        assert_eq!(names_in(tmp.path()), vec!["locked.txt"]);
    }

    #[test]
    fn git_blob_reads_one_bounded_version_from_gits_own_side() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "--quiet", "-b", "main"]);
        git(&["config", "user.name", "Host Test"]);
        git(&["config", "user.email", "host-test@example.invalid"]);
        git(&["config", "core.autocrlf", "false"]);

        fs::write(root.join("a.rs"), b"fn v1() {}\n").unwrap();
        git(&["add", "a.rs"]);
        // The index keeps v1 after the worktree moves on; this is exactly
        // the staged-then-edited comparison's old side.
        fs::write(root.join("a.rs"), b"fn v3() {}\n").unwrap();

        let host = LocalHost::new();
        assert_eq!(
            host.git_blob(root, ":a.rs", 1024).unwrap().unwrap(),
            b"fn v1() {}\n"
        );
        assert_eq!(
            host.git_blob(root, "HEAD:a.rs", 1024).unwrap(),
            None,
            "a side that no revision carries is empty, not a failed read"
        );

        git(&["commit", "--quiet", "-m", "base"]);
        assert_eq!(
            host.git_blob(root, "HEAD:a.rs", 1024).unwrap().unwrap(),
            b"fn v1() {}\n"
        );
        assert_eq!(host.git_blob(root, "HEAD:missing.rs", 1024).unwrap(), None);
        // A spec that resolves to a non-blob is a side Git defines as
        // absent, exactly like a missing path.
        assert_eq!(host.git_blob(root, "HEAD", 1024).unwrap(), None);

        let error = host.git_blob(root, ":a.rs", 4).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge, "{error}");
        assert_eq!(
            host.read_file(&root.join("a.rs"), 1024).unwrap(),
            b"fn v3() {}\n",
            "the worktree side keeps the edited bytes"
        );
    }

    #[test]
    fn git_blob_reports_a_broken_repository_instead_of_a_missing_side() {
        // No `.git` anywhere above this directory: `cat-file` fails, and the
        // failure must surface as an error — reading it as "the side does
        // not exist" would draw a repository problem as an empty file.
        let tmp = tempfile::TempDir::new().unwrap();
        let host = LocalHost::new();
        let error = host.git_blob(tmp.path(), "HEAD:a.rs", 1024).unwrap_err();
        assert!(
            error.to_string().contains("git could not read"),
            "the repository failure is named: {error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_writable_file_in_a_read_only_directory_is_written_in_place() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: `geteuid` takes nothing and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("ro");
        fs::create_dir(&dir).unwrap();
        let f = dir.join("doc.txt");
        fs::write(&f, b"old").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let wrote = LocalHost::new().write_file(&f, b"new");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        wrote.unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"new");
        assert_eq!(names_in(&dir), vec!["doc.txt"]);
    }
}
