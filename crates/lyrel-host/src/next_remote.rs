//! [`NextRemoteHost`]: L2 [`Host`] implementation over `lyrel-client::PushClient`
//! Next multiplexed RPC (`CONTROL`) and 16 KiB `BULK` streaming.
//!
//! Replaces legacy `RemoteHost` and `ControlHost` with zero dependency on
//! `lyrel-core` or `lyrel-protocol`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use lyrel_client::PushClient;
use lyrel_foundation::core::agent_history::PastSession;
use lyrel_foundation::host::sqlite::{
    SqliteCancel, SqliteCellRead, SqliteColumns, SqliteOpened, SqlitePage, SqliteQuery,
    SqliteValue,
};
use lyrel_foundation::host::{
    ContentLimits, ContentQuery, ContentResults, DocumentVersion, DocumentWrite, Entry, Host,
    HostId, Meta, Output, SearchHit, ShellInventory, WatchSub, WriteBaseline, guard_off_ui,
    path as host_path,
};
use lyrel_wire::file::{Baseline as WireBaseline, Host as WireHost, Reply as FileReply, Target, Version as WireVersion};
use lyrel_wire::push::HostRpcError;
use lyrel_wire::terminal::ManagedSsh;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// A remote [`Host`] backed by a Next v4 [`PushClient`] multiplexed stream.
pub struct NextRemoteHost {
    id: HostId,
    client: Mutex<PushClient>,
    os: Option<String>,
    separator: char,
    connected: AtomicBool,
}

impl NextRemoteHost {
    /// Wraps an already-connected [`PushClient`], querying the remote host's OS
    /// and path separator over the `host_info` RPC.
    pub fn from_push_client(id: HostId, mut client: PushClient) -> io::Result<Self> {
        let (info, _) = call_raw(&mut client, "host_info", json!({}))?;
        let os = info
            .get("os")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let separator = info
            .get("separator")
            .and_then(Value::as_str)
            .and_then(|s| s.chars().next())
            .unwrap_or('/');
        Ok(Self {
            id,
            client: Mutex::new(client),
            os,
            separator,
            connected: AtomicBool::new(true),
        })
    }

    /// Connects to a local or tunnelled `lyrel-runtime` state directory over the
    /// Next push endpoint.
    pub fn connect_runtime(id: HostId, state_dir: &Path) -> io::Result<Self> {
        let client = PushClient::connect(state_dir).map_err(anyhow_to_io)?;
        Self::from_push_client(id, client)
    }

    /// Connects to a managed SSH `lyrel-runtime` over a multiplexed SSH tunnel.
    pub fn connect_managed(
        id: HostId,
        runtime_bin: &Path,
        spec: &ManagedSsh,
    ) -> io::Result<Self> {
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

    fn rpc_json<T: DeserializeOwned>(&self, op: &str, params: Value) -> io::Result<T> {
        let (val, _) = self.rpc(op, params)?;
        serde_json::from_value(val).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn rpc(&self, op: &str, params: Value) -> io::Result<(Value, Option<Vec<u8>>)> {
        guard_off_ui();
        if !self.connected.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "NextRemoteHost is disconnected",
            ));
        }
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match call_raw(&mut guard, op, params) {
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
    op: &str,
    params: Value,
) -> io::Result<(Value, Option<Vec<u8>>)> {
    match client.host_rpc(op, params) {
        Ok(Ok(pair)) => Ok(pair),
        Ok(Err(rpc_err)) => Err(rpc_error_to_io(rpc_err)),
        Err(err) => Err(anyhow_to_io(err)),
    }
}

fn anyhow_to_io(err: anyhow::Error) -> io::Error {
    if let Some(io_err) = err.downcast_ref::<io::Error>() {
        io::Error::new(io_err.kind(), err.to_string())
    } else {
        io::Error::other(err.to_string())
    }
}

fn rpc_error_to_io(err: HostRpcError) -> io::Error {
    let kind = match err.kind.as_str() {
        "NotFound" => io::ErrorKind::NotFound,
        "PermissionDenied" => io::ErrorKind::PermissionDenied,
        "AlreadyExists" => io::ErrorKind::AlreadyExists,
        "InvalidInput" => io::ErrorKind::InvalidInput,
        "InvalidData" => io::ErrorKind::InvalidData,
        "Unsupported" => io::ErrorKind::Unsupported,
        "TimedOut" => io::ErrorKind::TimedOut,
        "BrokenPipe" => io::ErrorKind::BrokenPipe,
        "UnexpectedEof" => io::ErrorKind::UnexpectedEof,
        "Interrupted" => io::ErrorKind::Interrupted,
        "FileTooLarge" => io::ErrorKind::FileTooLarge,
        "DirectoryNotEmpty" => io::ErrorKind::DirectoryNotEmpty,
        "NotADirectory" => io::ErrorKind::NotADirectory,
        "IsADirectory" => io::ErrorKind::IsADirectory,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, err.message)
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

impl Host for NextRemoteHost {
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
        self.rpc_json(
            "read_dir",
            json!({
                "dir": pstr(dir),
                "root": root.map(pstr),
            }),
        )
    }

    fn stat(&self, p: &Path) -> io::Result<Meta> {
        self.rpc_json("stat", json!({ "path": pstr(p) }))
    }

    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        let (_, bulk) = self.rpc(
            "read_file",
            json!({
                "path": pstr(p),
                "max_bytes": max_bytes,
            }),
        )?;
        Ok(bulk.unwrap_or_default())
    }

    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        // For payloads exceeding a single control frame threshold, stream via
        // 16 KiB `BULK` `StartSave`/`FinishSave` (Overwrite) and stat.
        if bytes.len() > 64 * 1024 {
            let _ = self.write_document(p, bytes, WriteBaseline::Overwrite)?;
            return self.stat(p);
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        self.rpc_json(
            "write_file",
            json!({
                "path": pstr(p),
                "bytes_b64": b64,
            }),
        )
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
                "NextRemoteHost is disconnected",
            ));
        }
        let target = Target {
            host: WireHost::Runtime,
            path: pstr(p),
        };
        let wire_baseline = to_wire_baseline(baseline);
        let reply = {
            let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .save_document_streamed(target, wire_baseline, bytes.to_vec())
                .map_err(anyhow_to_io)?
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
        let _: Value = self.rpc_json("create_file_new", json!({ "path": pstr(p) }))?;
        Ok(())
    }

    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        let _: Value = self.rpc_json(
            "create_dir",
            json!({ "path": pstr(p), "recursive": recursive }),
        )?;
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let _: Value = self.rpc_json(
            "rename",
            json!({ "from": pstr(from), "to": pstr(to) }),
        )?;
        Ok(())
    }

    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        let _: Value = self.rpc_json(
            "remove",
            json!({ "path": pstr(p), "recursive": recursive }),
        )?;
        Ok(())
    }

    fn copy_path(&self, from: &Path, to: &Path) -> io::Result<()> {
        let _: Value = self.rpc_json(
            "copy_path",
            json!({ "from": pstr(from), "to": pstr(to) }),
        )?;
        Ok(())
    }

    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        let s: String = self.rpc_json("canonicalize", json!({ "path": pstr(p) }))?;
        Ok(PathBuf::from(s))
    }

    fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        let s: String = self.rpc_json("read_link", json!({ "path": pstr(p) }))?;
        Ok(PathBuf::from(s))
    }

    fn search(
        &self,
        roots: &[PathBuf],
        query: &str,
        limit: usize,
        max_dirs: usize,
        show_hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        self.rpc_json(
            "search",
            json!({
                "roots": roots,
                "query": query,
                "limit": limit,
                "max_dirs": max_dirs,
                "show_hidden": show_hidden,
            }),
        )
    }

    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &ContentQuery,
        limits: &ContentLimits,
    ) -> io::Result<ContentResults> {
        self.rpc_json(
            "search_content",
            json!({
                "roots": roots,
                "query": query,
                "limits": limits,
            }),
        )
    }

    fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
        let root: Option<String> = self.rpc_json("repo_root", json!({ "path": pstr(p) }))?;
        Ok(root.map(PathBuf::from))
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        self.rpc_json(
            "git",
            json!({
                "cwd": pstr(cwd),
                "args": args,
            }),
        )
    }

    fn git_blob(&self, cwd: &Path, spec: &str, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
        let (val, bulk) = self.rpc(
            "git_blob",
            json!({
                "cwd": pstr(cwd),
                "spec": spec,
                "max_bytes": max_bytes,
            }),
        )?;
        let present = val
            .get("present")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if present {
            Ok(Some(bulk.unwrap_or_default()))
        } else {
            Ok(None)
        }
    }

    fn shells(&self) -> io::Result<ShellInventory> {
        self.rpc_json("shells", json!({}))
    }

    fn agent_environment(&self) -> io::Result<BTreeMap<String, String>> {
        self.rpc_json("agent_environment", json!({}))
    }

    fn agent_sessions(&self, directory: Option<&Path>) -> io::Result<Vec<PastSession>> {
        self.rpc_json(
            "agent_sessions",
            json!({ "directory": directory.map(pstr) }),
        )
    }

    fn resolve_executable(&self, program: &str) -> io::Result<Option<PathBuf>> {
        let resolved: Option<String> =
            self.rpc_json("resolve_executable", json!({ "program": program }))?;
        Ok(resolved.map(PathBuf::from))
    }

    fn sqlite_open(&self, path: &Path, cancel: &SqliteCancel) -> io::Result<SqliteOpened> {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        self.rpc_json("sqlite_open", json!({ "path": pstr(path) }))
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
        self.rpc_json(
            "sqlite_columns",
            json!({ "view": view, "table": table }),
        )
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
        self.rpc_json(
            "sqlite_count",
            json!({ "view": view, "query": query }),
        )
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
        self.rpc_json(
            "sqlite_page",
            json!({ "view": view, "query": query }),
        )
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
        self.rpc_json(
            "sqlite_value",
            json!({
                "view": view,
                "query": query,
                "cell": {
                    "row": cell.row,
                    "column": cell.column,
                    "offset": cell.offset,
                    "max_bytes": cell.max_bytes,
                },
            }),
        )
    }

    fn sqlite_close(&self, view: u64) {
        let _ = self.rpc("sqlite_close", json!({ "view": view }));
    }

    fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file watching over NextRemoteHost is not yet enabled",
        ))
    }
}
