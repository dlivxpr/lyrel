//! Thin `Host` implementation for `lyrel-cli` backed by Next v4 `PushClient`
//! `CONTROL` RPC + 16 KiB `BULK` streaming (zero `tokio`/`russh`/`rusqlite`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use lyrel_client::PushClient;
use lyrel_foundation::core::agent_history::PastSession;
use lyrel_foundation::host::{
    ContentLimits, ContentQuery, ContentResults, DocumentVersion, DocumentWrite, Entry, Host,
    HostId, HostRead, HostWrite, Meta, Output, SearchHit, SharedHost, ShellInventory, WatchSub,
    WriteBaseline, path as host_path,
};
use lyrel_wire::push::HostRpcError;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub(crate) struct NextRpcHost {
    id: HostId,
    client: Arc<Mutex<PushClient>>,
    os: Option<String>,
    separator: char,
    connected: AtomicBool,
}

impl NextRpcHost {
    pub(crate) fn from_push_client(id: HostId, mut client: PushClient) -> io::Result<SharedHost> {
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
        Ok(Arc::new(Self {
            id,
            client: Arc::new(Mutex::new(client)),
            os,
            separator,
            connected: AtomicBool::new(true),
        }))
    }

    fn rpc(&self, op: &str, params: Value) -> io::Result<(Value, Option<Vec<u8>>)> {
        let mut guard = self
            .client
            .lock()
            .map_err(|_| io::Error::other("NextRpcHost client lock poisoned"))?;
        match call_raw(&mut guard, op, params) {
            Ok(val) => Ok(val),
            Err(err) => {
                if matches!(
                    err.kind(),
                    io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::UnexpectedEof
                ) {
                    self.connected.store(false, Ordering::Release);
                }
                Err(err)
            }
        }
    }

    fn rpc_json<T: DeserializeOwned>(&self, op: &str, params: Value) -> io::Result<T> {
        let (val, _) = self.rpc(op, params)?;
        serde_json::from_value(val).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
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
        Err(err) => Err(io::Error::new(io::ErrorKind::BrokenPipe, format!("{err:#}"))),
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

fn path_str(p: &Path) -> io::Result<String> {
    p.to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path is not valid UTF-8"))
}

impl Host for NextRpcHost {
    fn id(&self) -> HostId {
        self.id
    }

    fn os(&self) -> Option<&str> {
        self.os.as_deref()
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn separator(&self) -> char {
        self.separator
    }

    fn is_absolute(&self, path: &Path) -> bool {
        host_path::is_absolute(path, self.separator)
    }

    fn join(&self, base: &Path, child: &str) -> PathBuf {
        host_path::join(base, child, self.separator)
    }

    fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
        let root_str = root.map(path_str).transpose()?;
        self.rpc_json(
            "read_dir",
            json!({ "dir": path_str(dir)?, "root": root_str }),
        )
    }

    fn stat(&self, path: &Path) -> io::Result<Meta> {
        self.rpc_json("stat", json!({ "path": path_str(path)? }))
    }

    fn read_file(&self, path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        let (_, bulk) = self.rpc(
            "read_file",
            json!({ "path": path_str(path)?, "max_bytes": max_bytes }),
        )?;
        Ok(bulk.unwrap_or_default())
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn HostRead>> {
        let meta = self.stat(path)?;
        let bytes = self.read_file(path, meta.len.max(1) + 1024)?;
        Ok(Box::new(NextRpcRead {
            meta,
            bytes,
            offset: 0,
        }))
    }

    fn open_write(&self, path: &Path) -> io::Result<Box<dyn HostWrite>> {
        Ok(Box::new(NextRpcWrite {
            client: Arc::clone(&self.client),
            path: path.to_path_buf(),
            buf: Vec::new(),
        }))
    }

    fn write_file(&self, path: &Path, bytes: &[u8]) -> io::Result<Meta> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        self.rpc_json(
            "write_file",
            json!({ "path": path_str(path)?, "bytes_b64": b64 }),
        )
    }

    fn write_document(
        &self,
        path: &Path,
        bytes: &[u8],
        _baseline: WriteBaseline,
    ) -> io::Result<DocumentWrite> {
        let meta = self.write_file(path, bytes)?;
        Ok(DocumentWrite::Saved {
            version: DocumentVersion::of_bytes(bytes),
            mtime: meta.mtime,
        })
    }

    fn create_file_new(&self, path: &Path) -> io::Result<()> {
        let _ = self.rpc("create_file_new", json!({ "path": path_str(path)? }))?;
        Ok(())
    }

    fn create_dir(&self, path: &Path, recursive: bool) -> io::Result<()> {
        let _ = self.rpc(
            "create_dir",
            json!({ "path": path_str(path)?, "recursive": recursive }),
        )?;
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let _ = self.rpc(
            "rename",
            json!({ "from": path_str(from)?, "to": path_str(to)? }),
        )?;
        Ok(())
    }

    fn remove(&self, path: &Path, recursive: bool) -> io::Result<()> {
        let _ = self.rpc(
            "remove",
            json!({ "path": path_str(path)?, "recursive": recursive }),
        )?;
        Ok(())
    }

    fn copy_path(&self, from: &Path, to: &Path) -> io::Result<()> {
        let _ = self.rpc(
            "copy_path",
            json!({ "from": path_str(from)?, "to": path_str(to)? }),
        )?;
        Ok(())
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let s: String = self.rpc_json("canonicalize", json!({ "path": path_str(path)? }))?;
        Ok(PathBuf::from(s))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let s: String = self.rpc_json("read_link", json!({ "path": path_str(path)? }))?;
        Ok(PathBuf::from(s))
    }

    fn watch(&self, _roots: &[PathBuf]) -> io::Result<WatchSub> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "watch is not supported over CLI RPC",
        ))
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
            json!({ "roots": roots, "query": query, "limits": limits }),
        )
    }

    fn repo_root(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        let opt: Option<String> =
            self.rpc_json("repo_root", json!({ "path": path_str(path)? }))?;
        Ok(opt.map(PathBuf::from))
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        self.rpc_json("git", json!({ "cwd": path_str(cwd)?, "args": args }))
    }

    fn git_blob(&self, cwd: &Path, spec: &str, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
        let (val, bulk) = self.rpc(
            "git_blob",
            json!({ "cwd": path_str(cwd)?, "spec": spec, "max_bytes": max_bytes }),
        )?;
        if val.get("present").and_then(Value::as_bool).unwrap_or(false) {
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
        let dir = directory.map(path_str).transpose()?;
        self.rpc_json("agent_sessions", json!({ "directory": dir }))
    }

    fn resolve_executable(&self, program: &str) -> io::Result<Option<PathBuf>> {
        let opt: Option<String> =
            self.rpc_json("resolve_executable", json!({ "program": program }))?;
        Ok(opt.map(PathBuf::from))
    }
}

struct NextRpcRead {
    meta: Meta,
    bytes: Vec<u8>,
    offset: usize,
}

impl HostRead for NextRpcRead {
    fn meta(&self) -> Meta {
        self.meta.clone()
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

struct NextRpcWrite {
    client: Arc<Mutex<PushClient>>,
    path: PathBuf,
    buf: Vec<u8>,
}

impl HostWrite for NextRpcWrite {
    fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn commit(self: Box<Self>) -> io::Result<Meta> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&self.buf);
        let mut guard = self
            .client
            .lock()
            .map_err(|_| io::Error::other("NextRpcHost client lock poisoned"))?;
        let (val, _) = call_raw(
            &mut guard,
            "write_file",
            json!({ "path": path_str(&self.path)?, "bytes_b64": b64 }),
        )?;
        serde_json::from_value(val).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn cancel(self: Box<Self>) {
        // Uncommitted buffer is simply dropped without touching the remote path.
    }
}
