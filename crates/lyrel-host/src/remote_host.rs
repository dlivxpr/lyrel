//! [`RemoteHost`]: L2 [`Host`] implementation over `lyrel-client::PushClient`
//! multiplexed RPC (`CONTROL`) and 16 KiB `BULK` streaming.
//!
//! Replaces legacy `RemoteHost` and `ControlHost` with zero dependency on
//! `lyrel-core` or `lyrel-protocol`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lyrel_client::PushClient;
use lyrel_foundation::core::agent_history::PastSession;
use lyrel_foundation::host::sqlite::{
    SqliteCancel, SqliteCellRead, SqliteColumns, SqliteOpened, SqlitePage, SqliteQuery, SqliteValue,
};
use lyrel_foundation::host::{
    ContentLimits, ContentQuery, ContentResults, DocumentVersion, DocumentWrite, Entry, Host,
    HostId, HostRead, HostWrite, Meta, Output, SearchHit, ShellInventory, WatchSub, WriteBaseline,
    guard_off_ui, path as host_path,
};
use lyrel_wire::file::{
    Baseline as WireBaseline, Host as WireHost, Reply as FileReply, Target, Version as WireVersion,
};
use lyrel_wire::host::{HostRequest, HostResponse};
use lyrel_wire::terminal::ManagedSsh;

/// A remote [`Host`] backed by a [`PushClient`] multiplexed stream.
pub struct RemoteHost {
    id: HostId,
    client: Arc<Mutex<PushClient>>,
    os: Option<String>,
    separator: char,
    connected: AtomicBool,
}

impl RemoteHost {
    /// Wraps an already-connected [`PushClient`], querying the remote host's OS
    /// and path separator over [`HostRequest::HostInfo`].
    pub fn from_push_client(id: HostId, mut client: PushClient) -> io::Result<Self> {
        let (resp, _) = call_raw(&mut client, HostRequest::HostInfo)?;
        let info = match resp {
            HostResponse::HostInfo(info) => info,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected host_info reply: {other:?}"),
                ));
            }
        };
        Ok(Self {
            id,
            client: Arc::new(Mutex::new(client)),
            os: info.os,
            separator: info.separator,
            connected: AtomicBool::new(true),
        })
    }

    /// Connects to a local or tunnelled `lyrel-runtime` state directory over the
    /// runtime push endpoint.
    pub fn connect_runtime(id: HostId, state_dir: &Path) -> io::Result<Self> {
        let client = PushClient::connect(state_dir).map_err(anyhow_to_io)?;
        Self::from_push_client(id, client)
    }

    /// Connects to a managed SSH `lyrel-runtime` over a multiplexed SSH tunnel.
    pub fn connect_managed(id: HostId, runtime_bin: &Path, spec: &ManagedSsh) -> io::Result<Self> {
        let client = PushClient::prefer_managed(runtime_bin, spec)
            .map_err(anyhow_to_io)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "managed SSH Runtime does not advertise a push endpoint",
                )
            })?;
        Self::from_push_client(id, client)
    }

    /// Connects to a managed SSH `lyrel-runtime`, bootstrapping the remote
    /// Runtime + Holder if not yet running.
    pub fn connect_managed_bootstrap(
        id: HostId,
        runtime_bin: &Path,
        spec: &ManagedSsh,
        holder: Option<&str>,
    ) -> io::Result<Self> {
        let client = PushClient::prefer_managed_bootstrap(runtime_bin, spec, holder)
            .map_err(anyhow_to_io)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "managed SSH Runtime does not advertise a push endpoint",
                )
            })?;
        Self::from_push_client(id, client)
    }

    /// Disconnects this host handle (subsequent calls report disconnected).
    pub fn mark_disconnected(&self) {
        self.connected.store(false, Ordering::Release);
    }

    fn rpc(&self, req: HostRequest) -> io::Result<(HostResponse, Option<Vec<u8>>)> {
        guard_off_ui();
        if !self.connected.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "RemoteHost is disconnected",
            ));
        }
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match call_raw(&mut guard, req) {
            Ok(out) => Ok(out),
            Err(err) => {
                if matches!(
                    err.kind(),
                    io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::UnexpectedEof
                ) {
                    self.connected.store(false, Ordering::Release);
                }
                Err(err)
            }
        }
    }
}

fn call_raw(
    client: &mut PushClient,
    req: HostRequest,
) -> io::Result<(HostResponse, Option<Vec<u8>>)> {
    match client.host_rpc(req) {
        Ok(Ok(pair)) => Ok(pair),
        Ok(Err(rpc_err)) => Err(rpc_err.into_io()),
        Err(err) => Err(anyhow_to_io(err)),
    }
}

fn unexpected_response(op: &str, resp: HostResponse) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unexpected host RPC reply for `{op}`: {resp:?}"),
    )
}

fn anyhow_to_io(err: anyhow::Error) -> io::Error {
    if let Some(io_err) = err.downcast_ref::<io::Error>() {
        io::Error::new(io_err.kind(), err.to_string())
    } else {
        io::Error::other(err.to_string())
    }
}

fn to_wire_baseline(baseline: WriteBaseline) -> WireBaseline {
    match baseline {
        WriteBaseline::Version(v) => WireBaseline::Version(WireVersion {
            len: v.byte_len(),
            sha256: v.sha256(),
        }),
        WriteBaseline::Missing => WireBaseline::Missing,
        WriteBaseline::Overwrite => WireBaseline::Overwrite,
    }
}

fn pstr(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn save_streamed(
    client: &mut PushClient,
    p: &Path,
    baseline: WireBaseline,
    bytes: Vec<u8>,
) -> io::Result<FileReply> {
    let target = Target {
        host: WireHost::Runtime,
        path: pstr(p),
    };
    client
        .save_document_streamed(target, baseline, bytes)
        .map_err(anyhow_to_io)
}

fn save_overwrite_and_stat(client: &mut PushClient, p: &Path, bytes: Vec<u8>) -> io::Result<Meta> {
    match save_streamed(client, p, WireBaseline::Overwrite, bytes)? {
        FileReply::Saved(_) => match call_raw(client, HostRequest::Stat { path: pstr(p) })?.0 {
            HostResponse::Stat(meta) => Ok(meta),
            other => Err(unexpected_response("stat", other)),
        },
        other => Err(io::Error::other(format!(
            "unexpected streamed overwrite reply: {other:?}"
        ))),
    }
}

impl Host for RemoteHost {
    fn id(&self) -> HostId {
        self.id
    }

    fn os(&self) -> Option<&str> {
        self.os.as_deref()
    }

    fn separator(&self) -> char {
        self.separator
    }

    fn is_absolute(&self, p: &Path) -> bool {
        host_path::is_absolute_str(&pstr(p), self.separator)
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
        match self
            .rpc(HostRequest::ReadDir {
                dir: pstr(dir),
                root: root.map(pstr),
            })?
            .0
        {
            HostResponse::ReadDir(entries) => Ok(entries),
            other => Err(unexpected_response("read_dir", other)),
        }
    }

    fn stat(&self, p: &Path) -> io::Result<Meta> {
        match self.rpc(HostRequest::Stat { path: pstr(p) })?.0 {
            HostResponse::Stat(meta) => Ok(meta),
            other => Err(unexpected_response("stat", other)),
        }
    }

    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        let (resp, bulk) = self.rpc(HostRequest::ReadFile {
            path: pstr(p),
            max_bytes,
        })?;
        match resp {
            HostResponse::ReadFile { .. } => Ok(bulk.unwrap_or_default()),
            other => Err(unexpected_response("read_file", other)),
        }
    }

    fn open_read(&self, p: &Path) -> io::Result<Box<dyn HostRead>> {
        let meta = self.stat(p)?;
        if meta.is_dir {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", p.display()),
            ));
        }
        let bytes = self.read_file(p, meta.len.max(1) + 1024)?;
        Ok(Box::new(RemoteRead {
            meta,
            bytes,
            offset: 0,
        }))
    }

    fn open_write(&self, p: &Path) -> io::Result<Box<dyn HostWrite>> {
        guard_off_ui();
        if !self.connected.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "RemoteHost is disconnected",
            ));
        }
        Ok(Box::new(RemoteWrite {
            client: Arc::clone(&self.client),
            path: p.to_path_buf(),
            buf: Vec::new(),
        }))
    }

    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        guard_off_ui();
        if !self.connected.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "RemoteHost is disconnected",
            ));
        }
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        save_overwrite_and_stat(&mut guard, p, bytes.to_vec())
    }

    fn write_document(
        &self,
        p: &Path,
        bytes: &[u8],
        baseline: WriteBaseline,
    ) -> io::Result<DocumentWrite> {
        guard_off_ui();
        if !self.connected.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "RemoteHost is disconnected",
            ));
        }
        let wire_baseline = to_wire_baseline(baseline);
        let reply = {
            let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
            save_streamed(&mut guard, p, wire_baseline, bytes.to_vec())?
        };
        match reply {
            FileReply::Saved(ver) => {
                let mtime = self.stat(p).ok().and_then(|m| m.mtime);
                Ok(DocumentWrite::Saved {
                    version: DocumentVersion::from_digest(ver.len, ver.sha256),
                    mtime,
                })
            }
            FileReply::Conflict => {
                let mtime = self.stat(p).ok().and_then(|m| m.mtime);
                Ok(DocumentWrite::Conflict { mtime })
            }
            other => Err(io::Error::other(format!(
                "unexpected streamed save reply: {other:?}"
            ))),
        }
    }

    fn create_file_new(&self, p: &Path) -> io::Result<()> {
        match self.rpc(HostRequest::CreateFileNew { path: pstr(p) })?.0 {
            HostResponse::Unit => Ok(()),
            other => Err(unexpected_response("create_file_new", other)),
        }
    }

    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        match self
            .rpc(HostRequest::CreateDir {
                path: pstr(p),
                recursive,
            })?
            .0
        {
            HostResponse::Unit => Ok(()),
            other => Err(unexpected_response("create_dir", other)),
        }
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        match self
            .rpc(HostRequest::Rename {
                from: pstr(from),
                to: pstr(to),
            })?
            .0
        {
            HostResponse::Unit => Ok(()),
            other => Err(unexpected_response("rename", other)),
        }
    }

    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        match self
            .rpc(HostRequest::Remove {
                path: pstr(p),
                recursive,
            })?
            .0
        {
            HostResponse::Unit => Ok(()),
            other => Err(unexpected_response("remove", other)),
        }
    }

    fn copy_path(&self, from: &Path, to: &Path) -> io::Result<()> {
        match self
            .rpc(HostRequest::CopyPath {
                from: pstr(from),
                to: pstr(to),
            })?
            .0
        {
            HostResponse::Unit => Ok(()),
            other => Err(unexpected_response("copy_path", other)),
        }
    }

    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        match self.rpc(HostRequest::Canonicalize { path: pstr(p) })?.0 {
            HostResponse::Path(s) => Ok(PathBuf::from(s)),
            other => Err(unexpected_response("canonicalize", other)),
        }
    }

    fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        match self.rpc(HostRequest::ReadLink { path: pstr(p) })?.0 {
            HostResponse::Path(s) => Ok(PathBuf::from(s)),
            other => Err(unexpected_response("read_link", other)),
        }
    }

    fn search(
        &self,
        roots: &[PathBuf],
        query: &str,
        limit: usize,
        max_dirs: usize,
        show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        match self
            .rpc(HostRequest::Search {
                roots: roots.to_vec(),
                query: query.to_string(),
                limit,
                max_dirs,
                show_hidden,
            })?
            .0
        {
            HostResponse::Search(hits) => Ok(hits),
            other => Err(unexpected_response("search", other)),
        }
    }

    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &ContentQuery,
        limits: &ContentLimits,
    ) -> io::Result<ContentResults> {
        match self
            .rpc(HostRequest::SearchContent {
                roots: roots.to_vec(),
                query: query.clone(),
                limits: *limits,
            })?
            .0
        {
            HostResponse::SearchContent(results) => Ok(results),
            other => Err(unexpected_response("search_content", other)),
        }
    }

    fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
        match self.rpc(HostRequest::RepoRoot { path: pstr(p) })?.0 {
            HostResponse::OptionalPath(root) => Ok(root.map(PathBuf::from)),
            other => Err(unexpected_response("repo_root", other)),
        }
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        match self
            .rpc(HostRequest::Git {
                cwd: pstr(cwd),
                args: args.iter().map(|s| (*s).to_string()).collect(),
            })?
            .0
        {
            HostResponse::Git(out) => Ok(out),
            other => Err(unexpected_response("git", other)),
        }
    }

    fn git_blob(&self, cwd: &Path, spec: &str, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
        let (resp, bulk) = self.rpc(HostRequest::GitBlob {
            cwd: pstr(cwd),
            spec: spec.to_string(),
            max_bytes,
        })?;
        match resp {
            HostResponse::GitBlob { present: true } => Ok(Some(bulk.unwrap_or_default())),
            HostResponse::GitBlob { present: false } => Ok(None),
            other => Err(unexpected_response("git_blob", other)),
        }
    }

    fn shells(&self) -> io::Result<ShellInventory> {
        match self.rpc(HostRequest::Shells)?.0 {
            HostResponse::Shells(inv) => Ok(inv),
            other => Err(unexpected_response("shells", other)),
        }
    }

    fn agent_environment(&self) -> io::Result<BTreeMap<String, String>> {
        match self.rpc(HostRequest::AgentEnvironment)?.0 {
            HostResponse::AgentEnvironment(env) => Ok(env),
            other => Err(unexpected_response("agent_environment", other)),
        }
    }

    fn agent_sessions(&self, directory: Option<&Path>) -> io::Result<Vec<PastSession>> {
        match self
            .rpc(HostRequest::AgentSessions {
                directory: directory.map(pstr),
            })?
            .0
        {
            HostResponse::AgentSessions(values) => values
                .into_iter()
                .map(|v| {
                    serde_json::from_value(v)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
                })
                .collect(),
            other => Err(unexpected_response("agent_sessions", other)),
        }
    }

    fn resolve_executable(&self, program: &str) -> io::Result<Option<PathBuf>> {
        match self
            .rpc(HostRequest::ResolveExecutable {
                program: program.to_string(),
            })?
            .0
        {
            HostResponse::OptionalPath(resolved) => Ok(resolved.map(PathBuf::from)),
            other => Err(unexpected_response("resolve_executable", other)),
        }
    }

    fn sqlite_open(&self, path: &Path, cancel: &SqliteCancel) -> io::Result<SqliteOpened> {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        match self
            .rpc(HostRequest::SqliteOpen { path: pstr(path) })?
            .0
        {
            HostResponse::SqliteOpened(opened) => Ok(opened),
            other => Err(unexpected_response("sqlite_open", other)),
        }
    }

    fn sqlite_columns(
        &self,
        view: u64,
        table: &str,
        cancel: &SqliteCancel,
    ) -> io::Result<SqliteColumns> {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        match self
            .rpc(HostRequest::SqliteColumns {
                view,
                table: table.to_string(),
            })?
            .0
        {
            HostResponse::SqliteColumns(cols) => Ok(cols),
            other => Err(unexpected_response("sqlite_columns", other)),
        }
    }

    fn sqlite_count(
        &self,
        view: u64,
        query: &SqliteQuery,
        cancel: &SqliteCancel,
    ) -> io::Result<u64> {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        match self
            .rpc(HostRequest::SqliteCount {
                view,
                query: query.clone(),
            })?
            .0
        {
            HostResponse::SqliteCount(count) => Ok(count),
            other => Err(unexpected_response("sqlite_count", other)),
        }
    }

    fn sqlite_page(
        &self,
        view: u64,
        query: &SqliteQuery,
        cancel: &SqliteCancel,
    ) -> io::Result<SqlitePage> {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        match self
            .rpc(HostRequest::SqlitePage {
                view,
                query: query.clone(),
            })?
            .0
        {
            HostResponse::SqlitePage(page) => Ok(page),
            other => Err(unexpected_response("sqlite_page", other)),
        }
    }

    fn sqlite_value(
        &self,
        view: u64,
        query: &SqliteQuery,
        cell: SqliteCellRead,
        cancel: &SqliteCancel,
    ) -> io::Result<SqliteValue> {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        match self
            .rpc(HostRequest::SqliteValue {
                view,
                query: query.clone(),
                cell,
            })?
            .0
        {
            HostResponse::SqliteValue(value) => Ok(value),
            other => Err(unexpected_response("sqlite_value", other)),
        }
    }

    fn sqlite_close(&self, view: u64) {
        let _ = self.rpc(HostRequest::SqliteClose { view });
    }

    fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file watching over RemoteHost is not yet enabled",
        ))
    }
}

struct RemoteRead {
    meta: Meta,
    bytes: Vec<u8>,
    offset: usize,
}

impl HostRead for RemoteRead {
    fn meta(&self) -> Meta {
        self.meta
    }

    fn read_segment(&mut self, max_bytes: u64) -> io::Result<Vec<u8>> {
        if self.offset >= self.bytes.len() {
            return Ok(Vec::new());
        }
        let take = usize::try_from(max_bytes)
            .unwrap_or(usize::MAX)
            .min(self.bytes.len() - self.offset);
        let chunk = self.bytes[self.offset..self.offset + take].to_vec();
        self.offset += take;
        Ok(chunk)
    }
}

struct RemoteWrite {
    client: Arc<Mutex<PushClient>>,
    path: PathBuf,
    buf: Vec<u8>,
}

impl HostWrite for RemoteWrite {
    fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn commit(self: Box<Self>) -> io::Result<Meta> {
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        save_overwrite_and_stat(&mut guard, &self.path, self.buf)
    }

    fn cancel(self: Box<Self>) {
        // Uncommitted buffer is simply dropped without touching the remote path.
    }
}
