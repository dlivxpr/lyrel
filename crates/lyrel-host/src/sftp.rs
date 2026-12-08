//! Bare-SSH SFTP file access shaped like a [`Host`].
//!
//! Relocated from `lyrel-terminal` into `lyrel-host` and decoupled from legacy
//! `lyrel-core`/`lyrel-protocol` daemon SFTP ops. Speaks directly through an
//! [`SftpTransport`] (with a concrete `russh-sftp` + `lyrel-sftp` backend
//! [`RusshSftpTransport`]) and an optional [`DocumentWriter`] hook for
//! conditional saves.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use lyrel_foundation::host::{
    ContentLimits, ContentQuery, ContentResults, DocumentVersion, DocumentWrite, Entry, Host,
    HostId, MTime, Meta, Output, SearchHit, ShellInventory, WatchSub, WriteBaseline, guard_off_ui,
    path as host_path,
};
use lyrel_wire::terminal::SshHost;
use russh::{client as russh_client, keys as russh_keys};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpClientError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::{Handle as TokioHandle, Runtime as TokioRuntime};

pub type DocumentWriter =
    dyn Fn(String, &[u8], WriteBaseline) -> io::Result<DocumentWrite> + Send + Sync;

/// One directory entry reported by an [`SftpTransport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SftpDirEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub target_is_dir: bool,
    pub size: u64,
    pub mtime: Option<MTime>,
    pub readonly: bool,
}

/// Transport seam underneath [`SftpHost`].
///
/// Implemented directly over `russh-sftp` + `lyrel-sftp` by
/// [`RusshSftpTransport`], and implementable by any bare-SSH SFTP channel
/// adapter without pulling legacy daemon protocol types.
pub trait SftpTransport: Send + Sync + 'static {
    fn connection_key(&self) -> String;
    fn list_dir(&self, path: &str) -> io::Result<Vec<SftpDirEntry>>;
    fn stat(&self, path: &str) -> io::Result<Meta>;
    fn read_file(&self, path: &str, max_bytes: u64) -> io::Result<Vec<u8>>;
    fn write_file(&self, path: &str, bytes: &[u8]) -> io::Result<Meta>;
    fn write_document(
        &self,
        path: &str,
        bytes: &[u8],
        baseline: WriteBaseline,
    ) -> io::Result<DocumentWrite>;
    fn realpath(&self, path: &str) -> io::Result<String>;
    fn readlink(&self, path: &str) -> io::Result<String>;
    fn create_file_new(&self, path: &str) -> io::Result<()>;
    fn mkdir(&self, path: &str) -> io::Result<()>;
    fn rename(&self, from: &str, to: &str) -> io::Result<()>;
    fn remove_file(&self, path: &str) -> io::Result<()>;
    fn remove_dir(&self, path: &str) -> io::Result<()>;
}

/// Bare-SSH [`Host`] adapter backed by an [`SftpTransport`].
pub struct SftpHost {
    id: HostId,
    transport: Arc<dyn SftpTransport>,
    writer: Option<Box<DocumentWriter>>,
    /// Detected remote path separator (`b'/'` by default; latches to `b'\\'`
    /// as soon as a Windows path is observed from the server or caller).
    separator: AtomicU8,
}

impl SftpHost {
    pub fn new(transport: Arc<dyn SftpTransport>) -> Self {
        let id = HostId::from_connection_key(&transport.connection_key());
        Self {
            id,
            transport,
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
        if host_path::detect_separator(path) == '\\' {
            self.separator.store(b'\\', Ordering::Relaxed);
        }
    }

    /// Connects a bare-SSH [`SftpHost`] over `russh` + `russh-sftp` using the
    /// pinned `known_hosts` file and either public-key (with optional passphrase)
    /// or password authentication.
    pub fn connect_ssh(
        host: &SshHost,
        passphrase: Option<&str>,
        password: Option<&str>,
    ) -> io::Result<Self> {
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()?,
        );
        let key = format!("bare-ssh:{}@{}:{}", host.user, host.host, host.port);
        let host_owned = host.clone();
        let passphrase_owned = passphrase.map(str::to_owned);
        let password_owned = password.map(str::to_owned);
        let (session, stream) = rt.block_on(async move {
            tokio::time::timeout(Duration::from_secs(12), async {
                let config = russh_client::Config {
                    keepalive_interval: Some(Duration::from_secs(15)),
                    keepalive_max: 3,
                    ..Default::default()
                };
                let mut session = russh_client::connect(
                    Arc::new(config),
                    (host_owned.host.clone(), host_owned.port),
                    SftpSshVerify(host_owned.clone()),
                )
                .await
                .map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        format!("SSH SFTP connect failed: {e}"),
                    )
                })?;

                let mut authed = false;
                if !host_owned.identity.as_os_str().is_empty()
                    && let Ok(secret) = russh_keys::load_secret_key(
                        &host_owned.identity,
                        passphrase_owned.as_deref(),
                    )
                {
                    let hash = session
                        .best_supported_rsa_hash()
                        .await
                        .ok()
                        .flatten()
                        .flatten();
                    let with_alg = russh_keys::PrivateKeyWithHashAlg::new(Arc::new(secret), hash);
                    if let Ok(res) = session
                        .authenticate_publickey(&host_owned.user, with_alg)
                        .await
                        && res.success()
                    {
                        authed = true;
                    }
                }
                if !authed
                    && let Some(pw) = password_owned.as_deref()
                    && let Ok(res) = session.authenticate_password(&host_owned.user, pw).await
                    && res.success()
                {
                    authed = true;
                }
                if !authed {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "SSH SFTP authentication failed",
                    ));
                }

                let channel = session
                    .channel_open_session()
                    .await
                    .map_err(|e| io::Error::other(format!("opening SFTP channel failed: {e}")))?;
                channel.request_subsystem(true, "sftp").await.map_err(|e| {
                    io::Error::other(format!("requesting SFTP subsystem failed: {e}"))
                })?;
                Ok((Arc::new(session), channel.into_stream()))
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH SFTP connection timed out"))?
        })?;

        let mut transport = RusshSftpTransport::open(key, rt.handle().clone(), stream)?;
        transport.owned_runtime = Some(rt);
        transport.owned_session = Some(session);
        Ok(Self::new(Arc::new(transport)))
    }
}

struct SftpSshVerify(SshHost);

impl russh_client::Handler for SftpSshVerify {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        presented: &russh_keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let russh_keys::PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            return Ok(false);
        };
        let host = &self.0;
        Ok(russh_keys::known_hosts::check_known_hosts_path(
            &host.host,
            host.port,
            key,
            &host.known_hosts,
        )
        .unwrap_or(false))
    }
}

fn rpath(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn unsupported(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("{what} is not available over SFTP"),
    )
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
        host_path::is_absolute_str(&raw, self.separator())
    }

    fn read_dir(&self, dir: &Path, _root: Option<&Path>) -> io::Result<Vec<Entry>> {
        guard_off_ui();
        let raw = rpath(dir);
        self.observe_path(&raw);
        let entries = self.transport.list_dir(&raw)?;
        Ok(entries
            .into_iter()
            .map(|e| Entry {
                name: e.name,
                is_dir: e.is_dir || (e.is_symlink && e.target_is_dir),
                is_symlink: e.is_symlink,
                ignored: false,
            })
            .collect())
    }

    fn stat(&self, p: &Path) -> io::Result<Meta> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        self.transport.stat(&raw)
    }

    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        self.transport.read_file(&raw, max_bytes)
    }

    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        let resolved = self.transport.realpath(&raw)?;
        self.observe_path(&resolved);
        Ok(PathBuf::from(resolved))
    }

    fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        Ok(PathBuf::from(self.transport.readlink(&raw)?))
    }

    fn search(
        &self,
        _roots: &[PathBuf],
        _query: &str,
        _limit: usize,
        _max_dirs: usize,
        _show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        guard_off_ui();
        Err(unsupported("file search"))
    }

    fn search_content(
        &self,
        _roots: &[PathBuf],
        _query: &ContentQuery,
        _limits: &ContentLimits,
    ) -> io::Result<ContentResults> {
        guard_off_ui();
        Err(unsupported("content search"))
    }

    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        self.transport.write_file(&raw, bytes)
    }

    fn write_document(
        &self,
        p: &Path,
        bytes: &[u8],
        baseline: WriteBaseline,
    ) -> io::Result<DocumentWrite> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        if let Some(writer) = &self.writer {
            return writer(raw, bytes, baseline);
        }
        self.transport.write_document(&raw, bytes, baseline)
    }

    fn create_file_new(&self, p: &Path) -> io::Result<()> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        self.transport.create_file_new(&raw)
    }

    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        if !recursive {
            return self.transport.mkdir(&raw);
        }
        let sep = self.separator();
        let mut chain = Vec::new();
        let mut cur = raw.as_str();
        while !cur.is_empty() && cur != "/" && cur != "\\" {
            chain.push(cur.to_string());
            match cur.rfind(['/', '\\']) {
                Some(0) | None => break,
                Some(idx) => cur = &cur[..idx],
            }
        }
        let _ = sep;
        for dir in chain.into_iter().rev() {
            match self.transport.mkdir(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) if self.transport.stat(&dir).is_ok_and(|m| m.is_dir) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        guard_off_ui();
        let from_raw = rpath(from);
        let to_raw = rpath(to);
        self.observe_path(&from_raw);
        self.observe_path(&to_raw);
        self.transport.rename(&from_raw, &to_raw)
    }

    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        guard_off_ui();
        let raw = rpath(p);
        self.observe_path(&raw);
        let meta = self.transport.stat(&raw)?;
        if !meta.is_dir {
            return self.transport.remove_file(&raw);
        }
        if !recursive {
            return self.transport.remove_dir(&raw);
        }
        self.remove_dir_recursive(&raw)
    }

    fn repo_root(&self, _p: &Path) -> io::Result<Option<PathBuf>> {
        guard_off_ui();
        Ok(None)
    }

    fn git(&self, _cwd: &Path, _args: &[&str]) -> io::Result<Output> {
        guard_off_ui();
        Err(unsupported("git"))
    }

    fn shells(&self) -> io::Result<ShellInventory> {
        guard_off_ui();
        Err(unsupported("shell inventory"))
    }

    fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
        guard_off_ui();
        Err(unsupported("file watching"))
    }
}

impl SftpHost {
    fn remove_dir_recursive(&self, dir: &str) -> io::Result<()> {
        let sep = self.separator();
        for entry in self.transport.list_dir(dir)? {
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            let child = if dir.ends_with(sep) {
                format!("{dir}{}", entry.name)
            } else {
                format!("{dir}{sep}{}", entry.name)
            };
            if entry.is_dir && !entry.is_symlink {
                self.remove_dir_recursive(&child)?;
            } else {
                self.transport.remove_file(&child)?;
            }
        }
        self.transport.remove_dir(dir)
    }
}

/// Concrete [`SftpTransport`] backed directly by `russh_sftp::client::RawSftpSession`
/// and `lyrel_sftp::Session` (for conditional saves).
pub struct RusshSftpTransport {
    key: String,
    runtime: TokioHandle,
    raw: RawSftpSession,
    conditional: Option<lyrel_sftp::Session>,
    owned_session: Option<Arc<russh_client::Handle<SftpSshVerify>>>,
    owned_runtime: Option<Arc<TokioRuntime>>,
}

impl RusshSftpTransport {
    /// Opens a `RawSftpSession` on an established SFTP subsystem stream.
    pub fn open(
        key: impl Into<String>,
        runtime: TokioHandle,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    ) -> io::Result<Self> {
        let raw = RawSftpSession::new(stream);
        runtime.block_on(raw.init()).map_err(map_sftp_err)?;
        Ok(Self {
            key: key.into(),
            runtime,
            raw,
            conditional: None,
            owned_session: None,
            owned_runtime: None,
        })
    }

    /// Attaches a `lyrel_sftp::Session` for best-effort conditional writes
    /// (`posix-rename@openssh.com` / `hardlink@openssh.com` / `fsync@openssh.com`).
    pub fn with_conditional_session(mut self, session: lyrel_sftp::Session) -> Self {
        self.conditional = Some(session);
        self
    }
}

fn map_sftp_err(err: SftpClientError) -> io::Error {
    match &err {
        SftpClientError::Status(status) => {
            let kind = match status.status_code {
                StatusCode::NoSuchFile => io::ErrorKind::NotFound,
                StatusCode::PermissionDenied => io::ErrorKind::PermissionDenied,
                StatusCode::OpUnsupported => io::ErrorKind::Unsupported,
                _ => io::ErrorKind::Other,
            };
            io::Error::new(kind, err.to_string())
        }
        _ => io::Error::other(err.to_string()),
    }
}

fn attrs_to_meta(attrs: &FileAttributes) -> Meta {
    let perms = attrs.permissions.unwrap_or(0);
    let ftype = perms & 0o170000;
    Meta {
        is_dir: ftype == 0o040000,
        is_symlink: ftype == 0o120000,
        len: attrs.size.unwrap_or(0),
        mtime: attrs.mtime.filter(|&s| s != 0).map(|secs| MTime {
            secs: secs as i64,
            nanos: 0,
        }),
        readonly: perms != 0 && (perms & 0o222) == 0,
    }
}

const SFTP_CHUNK: u32 = 32 * 1024;

impl SftpTransport for RusshSftpTransport {
    fn connection_key(&self) -> String {
        self.key.clone()
    }

    fn list_dir(&self, path: &str) -> io::Result<Vec<SftpDirEntry>> {
        self.runtime.block_on(async {
            let handle = self.raw.opendir(path).await.map_err(map_sftp_err)?.handle;
            let mut out = Vec::new();
            loop {
                match self.raw.readdir(&handle).await {
                    Ok(name) => {
                        for file in name.files {
                            if file.filename == "." || file.filename == ".." {
                                continue;
                            }
                            let meta = attrs_to_meta(&file.attrs);
                            out.push(SftpDirEntry {
                                name: file.filename,
                                is_dir: meta.is_dir,
                                is_symlink: meta.is_symlink,
                                target_is_dir: false,
                                size: meta.len,
                                mtime: meta.mtime,
                                readonly: meta.readonly,
                            });
                        }
                    }
                    Err(SftpClientError::Status(s)) if s.status_code == StatusCode::Eof => break,
                    Err(e) => {
                        let _ = self.raw.close(handle).await;
                        return Err(map_sftp_err(e));
                    }
                }
            }
            let _ = self.raw.close(handle).await;
            Ok(out)
        })
    }

    fn stat(&self, path: &str) -> io::Result<Meta> {
        self.runtime.block_on(async {
            let attrs = self.raw.stat(path).await.map_err(map_sftp_err)?.attrs;
            Ok(attrs_to_meta(&attrs))
        })
    }

    fn read_file(&self, path: &str, max_bytes: u64) -> io::Result<Vec<u8>> {
        self.runtime.block_on(async {
            let handle = self
                .raw
                .open(path, OpenFlags::READ, FileAttributes::empty())
                .await
                .map_err(map_sftp_err)?
                .handle;
            let mut buf = Vec::new();
            let mut offset = 0u64;
            let res = loop {
                let want = max_bytes
                    .saturating_sub(offset)
                    .saturating_add(1)
                    .min(u64::from(SFTP_CHUNK)) as u32;
                match self.raw.read(&handle, offset, want).await {
                    Ok(data) => {
                        if data.data.is_empty() {
                            break Ok(());
                        }
                        offset += data.data.len() as u64;
                        if offset > max_bytes {
                            break Err(io::Error::new(
                                io::ErrorKind::FileTooLarge,
                                "SFTP file exceeds size limit",
                            ));
                        }
                        buf.extend_from_slice(&data.data);
                    }
                    Err(SftpClientError::Status(s)) if s.status_code == StatusCode::Eof => {
                        break Ok(());
                    }
                    Err(e) => break Err(map_sftp_err(e)),
                }
            };
            let _ = self.raw.close(handle).await;
            res?;
            Ok(buf)
        })
    }

    fn write_file(&self, path: &str, bytes: &[u8]) -> io::Result<Meta> {
        self.runtime.block_on(async {
            let handle = self
                .raw
                .open(
                    path,
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
                    FileAttributes::empty(),
                )
                .await
                .map_err(map_sftp_err)?
                .handle;
            let mut offset = 0u64;
            for chunk in bytes.chunks(SFTP_CHUNK as usize) {
                if let Err(e) = self.raw.write(&handle, offset, chunk.to_vec()).await {
                    let _ = self.raw.close(handle).await;
                    return Err(map_sftp_err(e));
                }
                offset += chunk.len() as u64;
            }
            let _ = self.raw.close(handle).await;
            let attrs = self.raw.stat(path).await.map_err(map_sftp_err)?.attrs;
            Ok(attrs_to_meta(&attrs))
        })
    }

    fn write_document(
        &self,
        path: &str,
        bytes: &[u8],
        baseline: WriteBaseline,
    ) -> io::Result<DocumentWrite> {
        if let Some(session) = &self.conditional {
            return self
                .runtime
                .block_on(session.write(path, bytes, baseline))
                .map_err(|err| {
                    if let Some(io_err) = err.downcast_ref::<io::Error>() {
                        io::Error::new(io_err.kind(), io_err.to_string())
                    } else {
                        io::Error::other(err.to_string())
                    }
                });
        }
        // Best-effort baseline check when no separate `lyrel_sftp::Session` is attached:
        // verify current remote file bytes against `baseline` before writing.
        match baseline {
            WriteBaseline::Overwrite => {}
            WriteBaseline::Missing => {
                if let Ok(meta) = self.stat(path) {
                    return Ok(DocumentWrite::Conflict { mtime: meta.mtime });
                }
            }
            WriteBaseline::Version(expected) => match self.read_file(path, 16 * 1024 * 1024) {
                Ok(current) => {
                    if DocumentVersion::of_bytes(&current) != expected {
                        let mtime = self.stat(path).ok().and_then(|m| m.mtime);
                        return Ok(DocumentWrite::Conflict { mtime });
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    return Ok(DocumentWrite::Conflict { mtime: None });
                }
                Err(err) => return Err(err),
            },
        }
        let meta = self.write_file(path, bytes)?;
        Ok(DocumentWrite::Saved {
            version: DocumentVersion::of_bytes(bytes),
            mtime: meta.mtime,
        })
    }

    fn realpath(&self, path: &str) -> io::Result<String> {
        self.runtime.block_on(async {
            let mut files = self.raw.realpath(path).await.map_err(map_sftp_err)?.files;
            files
                .pop()
                .map(|f| f.filename)
                .ok_or_else(|| io::Error::other("SFTP realpath returned no path"))
        })
    }

    fn readlink(&self, path: &str) -> io::Result<String> {
        self.runtime.block_on(async {
            let mut files = self.raw.readlink(path).await.map_err(map_sftp_err)?.files;
            files
                .pop()
                .map(|f| f.filename)
                .ok_or_else(|| io::Error::other("SFTP readlink returned no target"))
        })
    }

    fn create_file_new(&self, path: &str) -> io::Result<()> {
        self.runtime.block_on(async {
            let handle = self
                .raw
                .open(
                    path,
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                    FileAttributes::empty(),
                )
                .await
                .map_err(map_sftp_err)?
                .handle;
            self.raw.close(handle).await.map_err(map_sftp_err)?;
            Ok(())
        })
    }

    fn mkdir(&self, path: &str) -> io::Result<()> {
        self.runtime.block_on(async {
            self.raw
                .mkdir(path, FileAttributes::empty())
                .await
                .map_err(map_sftp_err)?;
            Ok(())
        })
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.runtime.block_on(async {
            self.raw.rename(from, to).await.map_err(map_sftp_err)?;
            Ok(())
        })
    }

    fn remove_file(&self, path: &str) -> io::Result<()> {
        self.runtime.block_on(async {
            self.raw.remove(path).await.map_err(map_sftp_err)?;
            Ok(())
        })
    }

    fn remove_dir(&self, path: &str) -> io::Result<()> {
        self.runtime.block_on(async {
            self.raw.rmdir(path).await.map_err(map_sftp_err)?;
            Ok(())
        })
    }
}
