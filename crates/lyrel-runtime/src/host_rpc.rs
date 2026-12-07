//! Server-side `Command::Host` RPC handler inside `lyrel-runtime`.
//!
//! Serves `NextRemoteHost` operations over the Next v4 `CONTROL` + 16 KiB `BULK`
//! multiplexed channels using `lyrel_foundation::host::local::LocalHost` with
//! `lyrel-runtime`'s read-only `SqliteService` attached.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use lyrel_foundation::host::local::LocalHost;
use lyrel_foundation::host::sqlite::{SqliteCancel, SqliteCellRead, SqliteQuery};
use lyrel_foundation::host::{ContentLimits, ContentQuery, SharedHost};
use lyrel_wire::methods::PermissionScope;
use lyrel_wire::push::HostRpcError;
use serde_json::{Value, json};

use crate::sqlite::SqliteService;

pub(crate) struct HostRpcService {
    host: SharedHost,
}

impl HostRpcService {
    pub(crate) fn new() -> Self {
        let host = LocalHost::with_capabilities(
            Some(Arc::new(SqliteService::new())),
            None,
            None,
            None,
            None,
            None,
            lyrel_foundation::core::agent_history::Roots::local,
        );
        Self { host }
    }

    /// Dispatches a `Command::Host` RPC.
    /// Returns `(Result<json, HostRpcError>, Option<bulk_payload_bytes>)`.
    pub(crate) fn dispatch(
        &self,
        op: &str,
        params: Value,
        allowed_scopes: &HashSet<PermissionScope>,
    ) -> (Result<Value, HostRpcError>, Option<Vec<u8>>) {
        let required = if is_mutating_op(op) {
            PermissionScope::MutateWorkspace
        } else {
            PermissionScope::ReadStatus
        };
        if !allowed_scopes.contains(&required) {
            return (
                Err(HostRpcError {
                    kind: "PermissionDenied".into(),
                    message: format!("host op `{op}` requires {required:?} scope"),
                }),
                None,
            );
        }
        match self.dispatch_inner(op, params) {
            Ok((val, bulk)) => (Ok(val), bulk),
            Err(err) => (Err(io_to_rpc_error(&err)), None),
        }
    }

    fn dispatch_inner(&self, op: &str, params: Value) -> io::Result<(Value, Option<Vec<u8>>)> {
        let h = &self.host;
        match op {
            "host_info" => Ok((
                json!({
                    "os": h.os(),
                    "separator": h.separator().to_string(),
                }),
                None,
            )),
            "read_dir" => {
                let dir = req_path(&params, "dir")?;
                let root = opt_path(&params, "root");
                let entries = h.read_dir(&dir, root.as_deref())?;
                Ok((to_json(&entries)?, None))
            }
            "stat" => {
                let path = req_path(&params, "path")?;
                let meta = h.stat(&path)?;
                Ok((to_json(&meta)?, None))
            }
            "read_file" => {
                let path = req_path(&params, "path")?;
                let max_bytes = params
                    .get("max_bytes")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid_input("missing max_bytes"))?;
                let bytes = h.read_file(&path, max_bytes)?;
                Ok((json!({ "len": bytes.len() }), Some(bytes)))
            }
            "write_file" => {
                let path = req_path(&params, "path")?;
                let b64 = params
                    .get("bytes_b64")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_input("missing bytes_b64"))?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| invalid_input(format!("invalid base64: {e}")))?;
                let meta = h.write_file(&path, &bytes)?;
                Ok((to_json(&meta)?, None))
            }
            "create_file_new" => {
                let path = req_path(&params, "path")?;
                h.create_file_new(&path)?;
                Ok((Value::Null, None))
            }
            "create_dir" => {
                let path = req_path(&params, "path")?;
                let recursive = params
                    .get("recursive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                h.create_dir(&path, recursive)?;
                Ok((Value::Null, None))
            }
            "rename" => {
                let from = req_path(&params, "from")?;
                let to = req_path(&params, "to")?;
                h.rename(&from, &to)?;
                Ok((Value::Null, None))
            }
            "remove" => {
                let path = req_path(&params, "path")?;
                let recursive = params
                    .get("recursive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                h.remove(&path, recursive)?;
                Ok((Value::Null, None))
            }
            "copy_path" => {
                let from = req_path(&params, "from")?;
                let to = req_path(&params, "to")?;
                h.copy_path(&from, &to)?;
                Ok((Value::Null, None))
            }
            "canonicalize" => {
                let path = req_path(&params, "path")?;
                let resolved = h.canonicalize(&path)?;
                Ok((json!(resolved.to_string_lossy()), None))
            }
            "read_link" => {
                let path = req_path(&params, "path")?;
                let target = h.read_link(&path)?;
                Ok((json!(target.to_string_lossy()), None))
            }
            "search" => {
                let roots: Vec<PathBuf> = from_field(&params, "roots")?;
                let query: String = from_field(&params, "query")?;
                let limit: usize = from_field(&params, "limit")?;
                let max_dirs: usize = from_field(&params, "max_dirs")?;
                let show_hidden: bool = from_field(&params, "show_hidden")?;
                let hits = h.search(&roots, &query, limit, max_dirs, show_hidden)?;
                Ok((to_json(&hits)?, None))
            }
            "search_content" => {
                let roots: Vec<PathBuf> = from_field(&params, "roots")?;
                let query: ContentQuery = from_field(&params, "query")?;
                let limits: ContentLimits = from_field(&params, "limits")?;
                let results = h.search_content(&roots, &query, &limits)?;
                Ok((to_json(&results)?, None))
            }
            "repo_root" => {
                let path = req_path(&params, "path")?;
                let root = h.repo_root(&path)?;
                Ok((
                    json!(root.map(|p| p.to_string_lossy().into_owned())),
                    None,
                ))
            }
            "git" => {
                let cwd = req_path(&params, "cwd")?;
                let args: Vec<String> = from_field(&params, "args")?;
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let out = h.git(&cwd, &arg_refs)?;
                Ok((to_json(&out)?, None))
            }
            "git_blob" => {
                let cwd = req_path(&params, "cwd")?;
                let spec: String = from_field(&params, "spec")?;
                let max_bytes: u64 = from_field(&params, "max_bytes")?;
                match h.git_blob(&cwd, &spec, max_bytes)? {
                    Some(bytes) => Ok((json!({ "present": true }), Some(bytes))),
                    None => Ok((json!({ "present": false }), None)),
                }
            }
            "shells" => {
                let inv = h.shells()?;
                Ok((to_json(&inv)?, None))
            }
            "agent_environment" => {
                let env = h.agent_environment()?;
                Ok((to_json(&env)?, None))
            }
            "agent_sessions" => {
                let dir = opt_path(&params, "directory");
                let sessions = h.agent_sessions(dir.as_deref())?;
                Ok((to_json(&sessions)?, None))
            }
            "resolve_executable" => {
                let program: String = from_field(&params, "program")?;
                let resolved = h.resolve_executable(&program)?;
                Ok((
                    json!(resolved.map(|p| p.to_string_lossy().into_owned())),
                    None,
                ))
            }
            "sqlite_open" => {
                let path = req_path(&params, "path")?;
                let opened = h.sqlite_open(&path, &SqliteCancel::default())?;
                Ok((to_json(&opened)?, None))
            }
            "sqlite_columns" => {
                let view: u64 = from_field(&params, "view")?;
                let table: String = from_field(&params, "table")?;
                let cols = h.sqlite_columns(view, &table, &SqliteCancel::default())?;
                Ok((to_json(&cols)?, None))
            }
            "sqlite_count" => {
                let view: u64 = from_field(&params, "view")?;
                let query: SqliteQuery = from_field(&params, "query")?;
                let count = h.sqlite_count(view, &query, &SqliteCancel::default())?;
                Ok((json!(count), None))
            }
            "sqlite_page" => {
                let view: u64 = from_field(&params, "view")?;
                let query: SqliteQuery = from_field(&params, "query")?;
                let page = h.sqlite_page(view, &query, &SqliteCancel::default())?;
                Ok((to_json(&page)?, None))
            }
            "sqlite_value" => {
                let view: u64 = from_field(&params, "view")?;
                let query: SqliteQuery = from_field(&params, "query")?;
                let cell_val = params
                    .get("cell")
                    .ok_or_else(|| invalid_input("missing field `cell`"))?;
                let cell = SqliteCellRead {
                    row: from_field(cell_val, "row")?,
                    column: from_field(cell_val, "column")?,
                    offset: from_field(cell_val, "offset")?,
                    max_bytes: from_field(cell_val, "max_bytes")?,
                };
                let value = h.sqlite_value(view, &query, cell, &SqliteCancel::default())?;
                Ok((to_json(&value)?, None))
            }
            "sqlite_close" => {
                let view: u64 = from_field(&params, "view")?;
                h.sqlite_close(view);
                Ok((Value::Null, None))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported host RPC op: {op}"),
            )),
        }
    }
}

fn is_mutating_op(op: &str) -> bool {
    matches!(
        op,
        "write_file" | "create_file_new" | "create_dir" | "rename" | "remove" | "copy_path"
    )
}

fn req_path(params: &Value, field: &str) -> io::Result<PathBuf> {
    params
        .get(field)
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| invalid_input(format!("missing path field `{field}`")))
}

fn opt_path(params: &Value, field: &str) -> Option<PathBuf> {
    params
        .get(field)
        .and_then(Value::as_str)
        .map(PathBuf::from)
}

fn from_field<T: serde::de::DeserializeOwned>(params: &Value, field: &str) -> io::Result<T> {
    let val = params
        .get(field)
        .cloned()
        .ok_or_else(|| invalid_input(format!("missing field `{field}`")))?;
    serde_json::from_value(val)
        .map_err(|e| invalid_input(format!("invalid field `{field}`: {e}")))
}

fn to_json<T: serde::Serialize>(val: &T) -> io::Result<Value> {
    serde_json::to_value(val).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn invalid_input(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

pub(crate) fn io_to_rpc_error(err: &io::Error) -> HostRpcError {
    let kind = match err.kind() {
        io::ErrorKind::NotFound => "NotFound",
        io::ErrorKind::PermissionDenied => "PermissionDenied",
        io::ErrorKind::AlreadyExists => "AlreadyExists",
        io::ErrorKind::InvalidInput => "InvalidInput",
        io::ErrorKind::InvalidData => "InvalidData",
        io::ErrorKind::Unsupported => "Unsupported",
        io::ErrorKind::TimedOut => "TimedOut",
        io::ErrorKind::BrokenPipe => "BrokenPipe",
        io::ErrorKind::UnexpectedEof => "UnexpectedEof",
        io::ErrorKind::Interrupted => "Interrupted",
        io::ErrorKind::FileTooLarge => "FileTooLarge",
        io::ErrorKind::DirectoryNotEmpty => "DirectoryNotEmpty",
        io::ErrorKind::NotADirectory => "NotADirectory",
        io::ErrorKind::IsADirectory => "IsADirectory",
        _ => "Other",
    };
    HostRpcError {
        kind: kind.into(),
        message: err.to_string(),
    }
}

#[allow(dead_code)]
fn _assert_path_used(_: &Path) {}
