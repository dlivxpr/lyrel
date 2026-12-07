//! The SFTP browser's file access, shaped like a [`Host`].
//!
//! The built-in editor speaks `Host` and nothing else — that is how it opens
//! and saves files on the local machine and over a remote workspace. An SSH
//! pane's files come over SFTP instead, which had no `Host`, so double-click
//! could only download (#656). Browsing and transfers use the pane's SFTP
//! channel. Editor saves use the shared writer when the desktop has routed
//! this connection to it.
//!
//! Calls block on a daemon round trip, so they must stay off the UI thread;
//! `HostOps` already guarantees that for every `Host`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

use lyrel_core::daemon::protocol::{SftpEntry, SftpEntryKind, SftpOp, SftpOpResult};
use lyrel_core::host::{DocumentWrite, ShellInventory, WriteBaseline};
use lyrel_ui_base::host_ops::{Entry, Host, HostId, MTime, Meta, Output, SearchHit, WatchSub};

use crate::legacy_terminal::sftp_client::SftpEndpoint;

type DocumentWriter =
    dyn Fn(String, &[u8], WriteBaseline) -> io::Result<DocumentWrite> + Send + Sync;

pub struct SftpHost {
    id: HostId,
    route: SftpEndpoint,
    writer: Option<Box<DocumentWriter>>,
    /// Detected remote path separator (`b'/'` by default; latches to `b'\\'`
    /// as soon as a Windows path is observed from the server or caller).
    separator: AtomicU8,
}

impl SftpHost {
    pub fn new(route: impl Into<SftpEndpoint>) -> Self {
        let route = route.into();
        let id = HostId::from_connection_key(&route.connection_key());
        SftpHost {
            id,
            route,
            writer: None,
            separator: AtomicU8::new(b'/'),
        }
    }

    pub fn with_document_writer(
        mut self,
        writer: impl Fn(String, &[u8], WriteBaseline) -> io::Result<DocumentWrite>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.writer = Some(Box::new(writer));
        self
    }

    pub fn observe_path(&self, path: &str) {
        if lyrel_core::host::path::detect_separator(path) == '\\' {
            self.separator.store(b'\\', Ordering::Relaxed);
        }
    }

    fn op(&self, op: SftpOp) -> io::Result<SftpOpResult> {
        match self.route.op(op) {
            SftpOpResult::Error(e) => Err(sftp_io(e)),
            other => Ok(other),
        }
    }
}

fn rpath(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// An SFTP error is a string by the time it crosses the daemon socket. The
/// editor's error toasts speak in `io::ErrorKind`, so the two failures a
/// person can act on are picked back out of the text; everything else stays
/// verbatim.
fn sftp_io(msg: String) -> io::Error {
    let lower = msg.to_lowercase();
    let kind = if lower.contains("no such file") {
        io::ErrorKind::NotFound
    } else if lower.contains("permission denied") {
        io::ErrorKind::PermissionDenied
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(kind, msg)
}

fn unsupported(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("{what} is not available over SFTP"),
    )
}

fn unexpected(op: &str) -> io::Error {
    io::Error::other(format!("unexpected SFTP reply to {op}"))
}

fn meta_from_entry(e: &SftpEntry) -> Meta {
    Meta {
        is_dir: matches!(e.kind, SftpEntryKind::Dir),
        is_symlink: matches!(e.kind, SftpEntryKind::Symlink),
        len: e.size,
        // An absent mtime comes across as 0; epoch-0 files are a curiosity,
        // "no answer" is what 0 actually means here.
        mtime: (e.mtime != 0).then_some(MTime {
            secs: e.mtime as i64,
            nanos: 0,
        }),
        readonly: e.permissions != 0 && (e.permissions & 0o222) == 0,
    }
}

impl Host for SftpHost {
    fn is_machine_host(&self) -> bool {
        false
    }
    fn id(&self) -> HostId {
        self.id
    }

    fn os(&self) -> Option<&str> {
        (self.separator() == '\\').then_some("windows")
    }

    fn separator(&self) -> char {
        self.separator.load(Ordering::Relaxed) as char
    }

    fn is_absolute(&self, p: &Path) -> bool {
        let raw = rpath(p);
        self.observe_path(&raw);
        lyrel_core::host::path::is_absolute_str(&raw, self.separator())
    }

    fn read_dir(&self, dir: &Path, _root: Option<&Path>) -> io::Result<Vec<Entry>> {
        let raw = rpath(dir);
        self.observe_path(&raw);
        let entries = self.route.list(&raw).map_err(sftp_io)?;
        Ok(entries
            .iter()
            .map(|e| Entry {
                name: e.name.clone(),
                is_dir: matches!(e.kind, SftpEntryKind::Dir)
                    || (matches!(e.kind, SftpEntryKind::Symlink) && e.target_is_dir),
                is_symlink: matches!(e.kind, SftpEntryKind::Symlink),
                ignored: false,
            })
            .collect())
    }

    fn stat(&self, p: &Path) -> io::Result<Meta> {
        let raw = rpath(p);
        self.observe_path(&raw);
        match self.op(SftpOp::Stat { path: raw })? {
            SftpOpResult::Stat(entry) => Ok(meta_from_entry(&entry)),
            _ => Err(unexpected("Stat")),
        }
    }

    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        let raw = rpath(p);
        self.observe_path(&raw);
        match self.op(SftpOp::ReadFile {
            path: raw,
            max_bytes,
        })? {
            SftpOpResult::File { bytes, .. } => Ok(bytes),
            _ => Err(unexpected("ReadFile")),
        }
    }

    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        let raw = rpath(p);
        self.observe_path(&raw);
        match self.op(SftpOp::Realpath { path: raw })? {
            SftpOpResult::Link(resolved) => {
                self.observe_path(&resolved);
                Ok(PathBuf::from(resolved))
            }
            _ => Err(unexpected("Realpath")),
        }
    }

    fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        match self.op(SftpOp::Readlink { path: rpath(p) })? {
            SftpOpResult::Link(target) => Ok(PathBuf::from(target)),
            _ => Err(unexpected("Readlink")),
        }
    }

    fn search(
        &self,
        _roots: &[PathBuf],
        _query: &str,
        _limit: usize,
        _max_dirs: usize,
        _show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        Err(unsupported("search"))
    }

    fn search_content(
        &self,
        _roots: &[PathBuf],
        _query: &lyrel_core::host::ContentQuery,
        _limits: &lyrel_core::host::ContentLimits,
    ) -> io::Result<lyrel_core::host::ContentResults> {
        Err(unsupported("search"))
    }

    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        match self.op(SftpOp::WriteFile {
            path: rpath(p),
            bytes: bytes.to_vec(),
        })? {
            SftpOpResult::Stat(entry) => Ok(meta_from_entry(&entry)),
            _ => Err(unexpected("WriteFile")),
        }
    }

    fn write_document(
        &self,
        path: &Path,
        bytes: &[u8],
        baseline: lyrel_core::host::WriteBaseline,
    ) -> io::Result<lyrel_core::host::DocumentWrite> {
        if let Some(writer) = &self.writer {
            return writer(rpath(path), bytes, baseline);
        }
        if matches!(baseline, WriteBaseline::Version(_)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The shared file writer cannot authenticate this SFTP connection. Use Save As or explicitly overwrite to keep your draft.",
            ));
        }
        match self.op(SftpOp::WriteDocument {
            path: rpath(path),
            bytes: bytes.to_vec(),
            baseline,
        })? {
            SftpOpResult::DocumentWrite(outcome) => Ok(outcome),
            SftpOpResult::DocumentSaveUnavailable(message) => {
                Err(io::Error::new(io::ErrorKind::Unsupported, message))
            }
            _ => Err(unexpected("WriteDocument")),
        }
    }

    fn create_file_new(&self, p: &Path) -> io::Result<()> {
        self.op(SftpOp::CreateFile { path: rpath(p) })?;
        Ok(())
    }

    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        let path = rpath(p);
        self.observe_path(&path);
        if !recursive {
            self.op(SftpOp::Mkdir { path })?;
            return Ok(());
        }
        // SFTP mkdir has no `-p`; walk down from the root, tolerating every
        // prefix that already exists, then let a stat of the full path be the
        // judge of whether the walk actually arrived.
        let sep = self.separator();
        let mut prefixes = vec![path.clone()];
        let mut cursor = PathBuf::from(&path);
        while let Some(parent) = lyrel_core::host::path::parent(&cursor, sep) {
            let parent_str = parent.to_string_lossy().into_owned();
            if parent_str == "/"
                || (sep == '\\' && parent_str.len() <= 3 && parent_str.ends_with(":\\"))
            {
                break;
            }
            prefixes.push(parent_str);
            cursor = parent;
        }
        for prefix in prefixes.into_iter().rev() {
            let _ = self.op(SftpOp::Mkdir { path: prefix });
        }
        if self.stat(p)?.is_dir {
            Ok(())
        } else {
            Err(io::Error::other(format!("{path} is not a directory")))
        }
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.op(SftpOp::Rename {
            from: rpath(from),
            to: rpath(to),
        })?;
        Ok(())
    }

    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        // Unlink first. It is the right call for files and for symlinks —
        // including a symlink to a directory, which stat would follow and a
        // stat-then-recurse would wrongly descend into. Only something unlink
        // cannot take down, a real directory, moves on to the next question.
        let file_err = match self.op(SftpOp::RemoveFile { path: rpath(p) }) {
            Ok(_) => return Ok(()),
            Err(e) => e,
        };
        match self.stat(p) {
            Ok(meta) if meta.is_dir => {
                if !recursive {
                    return Err(unsupported("non-recursive directory removal"));
                }
                self.op(SftpOp::RemoveDir { path: rpath(p) })?;
                Ok(())
            }
            _ => Err(file_err),
        }
    }

    fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
        let output = self.git(p, &["rev-parse", "--show-toplevel"])?;
        if output.status != Some(0) {
            return Ok(None);
        }
        let root = String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from);
        Ok(root)
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        match self.op(SftpOp::Git {
            cwd: rpath(cwd),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
        })? {
            SftpOpResult::Git {
                status,
                stdout,
                stderr,
            } => Ok(Output {
                status: Some(status),
                stdout,
                stderr,
            }),
            _ => Err(unexpected("Git")),
        }
    }

    fn shells(&self) -> io::Result<ShellInventory> {
        Err(unsupported("shell discovery"))
    }

    fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
        Err(unsupported("file watching"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_terminal::route::SftpRoute;

    #[test]
    fn the_host_id_is_stable_and_never_local() {
        let a = SftpHost::new(SftpRoute::new(4, None));
        let b = SftpHost::new(SftpRoute::new(4, None));
        let c = SftpHost::new(SftpRoute::new(5, None));
        assert_eq!(a.id(), b.id());
        assert_ne!(a.id(), c.id());
        assert!(!a.id().is_local());
    }

    #[test]
    fn sftp_host_detects_remote_windows_separators_and_joins_accordingly() {
        let host = SftpHost::new(SftpRoute::new(42, None));
        assert_eq!(host.separator(), '/');
        assert_eq!(host.os(), None);
        assert!(host.is_absolute(Path::new("/home/dev")));
        assert_eq!(
            host.join(Path::new("/home/dev"), "src"),
            PathBuf::from("/home/dev/src")
        );

        assert!(host.is_absolute(Path::new(r"C:\work\proj")));
        assert_eq!(host.separator(), '\\');
        assert_eq!(host.os(), Some("windows"));
        assert_eq!(
            host.join(Path::new(r"C:\work\proj"), "src"),
            PathBuf::from(r"C:\work\proj\src")
        );
        assert_eq!(
            host.join(Path::new(r"C:\work\proj"), r"D:\other\file.rs"),
            PathBuf::from(r"D:\other\file.rs")
        );
    }

    #[test]
    fn meta_mapping_reads_kind_size_and_mtime() {
        let m = meta_from_entry(&SftpEntry {
            name: "notes.md".into(),
            kind: SftpEntryKind::File,
            size: 42,
            mtime: 1_700_000_000,
            permissions: 0o100644,
            target_is_dir: false,
        });
        assert!(!m.is_dir);
        assert!(!m.is_symlink);
        assert_eq!(m.len, 42);
        assert_eq!(
            m.mtime,
            Some(MTime {
                secs: 1_700_000_000,
                nanos: 0
            })
        );

        let dir = meta_from_entry(&SftpEntry {
            name: "src".into(),
            kind: SftpEntryKind::Dir,
            size: 4096,
            mtime: 0,
            permissions: 0o40755,
            target_is_dir: false,
        });
        assert!(dir.is_dir);
        assert_eq!(dir.mtime, None, "an absent mtime crosses the wire as 0");
    }

    #[test]
    fn meta_mapping_derives_readonly_from_posix_permissions() {
        let entry = |kind, permissions| SftpEntry {
            name: "item".into(),
            kind,
            size: 10,
            mtime: 0,
            permissions,
            target_is_dir: false,
        };
        assert!(!meta_from_entry(&entry(SftpEntryKind::File, 0o100644)).readonly);
        assert!(!meta_from_entry(&entry(SftpEntryKind::File, 0o100600)).readonly);
        assert!(meta_from_entry(&entry(SftpEntryKind::File, 0o100444)).readonly);
        assert!(meta_from_entry(&entry(SftpEntryKind::File, 0o100400)).readonly);
        assert!(meta_from_entry(&entry(SftpEntryKind::File, 0o100000)).readonly);
        assert!(!meta_from_entry(&entry(SftpEntryKind::Dir, 0o40755)).readonly);
        assert!(meta_from_entry(&entry(SftpEntryKind::Dir, 0o40555)).readonly);
        assert!(
            !meta_from_entry(&entry(SftpEntryKind::File, 0)).readonly,
            "absent permissions (0) must not mark the entry readonly"
        );
    }

    #[test]
    fn actionable_failures_get_their_io_kind_back() {
        assert_eq!(
            sftp_io("2: No such file or directory".into()).kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            sftp_io("3: Permission denied".into()).kind(),
            io::ErrorKind::PermissionDenied
        );
        let other = sftp_io("I/O: broken pipe".into());
        assert_eq!(other.kind(), io::ErrorKind::Other);
        assert_eq!(other.to_string(), "I/O: broken pipe");
    }

    #[test]
    fn paths_are_posix_regardless_of_the_local_platform() {
        let host = SftpHost::new(SftpRoute::new(1, None));
        assert_eq!(host.separator(), '/');
        assert!(host.is_absolute(Path::new("/home/deploy")));
        assert!(!host.is_absolute(Path::new("relative/path")));
        assert_eq!(
            host.join(Path::new("/home/deploy"), "notes.md"),
            PathBuf::from("/home/deploy/notes.md")
        );
    }
}