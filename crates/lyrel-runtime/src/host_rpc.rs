//! Server-side `Command::Host` RPC handler inside `lyrel-runtime`.
//!
//! Serves `RemoteHost` operations over the `CONTROL` + 16 KiB `BULK`
//! multiplexed channels using `lyrel_foundation::host::local::LocalHost` with
//! the shared `lyrel-sqlite` read-only `SqliteService` attached.

use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use lyrel_foundation::host::SharedHost;
use lyrel_foundation::host::local::LocalHost;
use lyrel_foundation::host::sqlite::SqliteCancel;
use lyrel_wire::host::{HostInfo, HostRequest, HostResponse};
use lyrel_wire::methods::PermissionScope;
use lyrel_wire::push::{HostRpcError, HostRpcErrorKind};

use lyrel_sqlite::SqliteService;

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

    /// Dispatches a strongly typed `Command::Host(HostRequest)` RPC.
    /// Returns `(Result<HostResponse, HostRpcError>, Option<bulk_payload_bytes>)`.
    pub(crate) fn dispatch(
        &self,
        req: HostRequest,
        allowed_scopes: &HashSet<PermissionScope>,
    ) -> (Result<HostResponse, HostRpcError>, Option<Vec<u8>>) {
        let required = req.required_scope();
        if !allowed_scopes.contains(&required) {
            return (
                Err(HostRpcError {
                    kind: HostRpcErrorKind::PermissionDenied,
                    message: format!("host op `{}` requires {required:?} scope", req.op_name()),
                }),
                None,
            );
        }
        match self.dispatch_inner(req) {
            Ok((resp, bulk)) => (Ok(resp), bulk),
            Err(err) => (Err(HostRpcError::from_io(&err)), None),
        }
    }

    /// Retire one read view through the engine seam. A push connection's RAII
    /// cleanup calls this for every view the connection still owns when it
    /// ends (#653); unknown ids are already closed.
    pub(crate) fn close_sqlite_view(&self, view: u64) {
        self.host.sqlite_close(view);
    }

    fn dispatch_inner(&self, req: HostRequest) -> io::Result<(HostResponse, Option<Vec<u8>>)> {
        let h = &self.host;
        match req {
            HostRequest::HostInfo => Ok((
                HostResponse::HostInfo(HostInfo {
                    os: h.os().map(ToOwned::to_owned),
                    separator: h.separator(),
                }),
                None,
            )),
            HostRequest::ReadDir { dir, root } => {
                let dir = PathBuf::from(dir);
                let root = root.map(PathBuf::from);
                let entries = h.read_dir(&dir, root.as_deref())?;
                Ok((HostResponse::ReadDir(entries), None))
            }
            HostRequest::Stat { path } => {
                let meta = h.stat(&PathBuf::from(path))?;
                Ok((HostResponse::Stat(meta), None))
            }
            HostRequest::ReadFile { path, max_bytes } => {
                let bytes = h.read_file(&PathBuf::from(path), max_bytes)?;
                let len = bytes.len();
                Ok((HostResponse::ReadFile { len }, Some(bytes)))
            }
            HostRequest::CreateFileNew { path } => {
                h.create_file_new(&PathBuf::from(path))?;
                Ok((HostResponse::Unit, None))
            }
            HostRequest::CreateDir { path, recursive } => {
                h.create_dir(&PathBuf::from(path), recursive)?;
                Ok((HostResponse::Unit, None))
            }
            HostRequest::Rename { from, to } => {
                h.rename(&PathBuf::from(from), &PathBuf::from(to))?;
                Ok((HostResponse::Unit, None))
            }
            HostRequest::Remove { path, recursive } => {
                h.remove(&PathBuf::from(path), recursive)?;
                Ok((HostResponse::Unit, None))
            }
            HostRequest::CopyPath { from, to } => {
                h.copy_path(&PathBuf::from(from), &PathBuf::from(to))?;
                Ok((HostResponse::Unit, None))
            }
            HostRequest::Canonicalize { path } => {
                let resolved = h.canonicalize(&PathBuf::from(path))?;
                Ok((
                    HostResponse::Path(resolved.to_string_lossy().into_owned()),
                    None,
                ))
            }
            HostRequest::ReadLink { path } => {
                let target = h.read_link(&PathBuf::from(path))?;
                Ok((
                    HostResponse::Path(target.to_string_lossy().into_owned()),
                    None,
                ))
            }
            HostRequest::Search {
                roots,
                query,
                limit,
                max_dirs,
                show_hidden,
            } => {
                let hits = h.search(&roots, &query, limit, max_dirs, show_hidden)?;
                Ok((HostResponse::Search(hits), None))
            }
            HostRequest::SearchContent {
                roots,
                query,
                limits,
            } => {
                let results = h.search_content(&roots, &query, &limits)?;
                Ok((HostResponse::SearchContent(results), None))
            }
            HostRequest::RepoRoot { path } => {
                let root = h.repo_root(&PathBuf::from(path))?;
                Ok((
                    HostResponse::OptionalPath(root.map(|p| p.to_string_lossy().into_owned())),
                    None,
                ))
            }
            HostRequest::Git { cwd, args } => {
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let out = h.git(&PathBuf::from(cwd), &arg_refs)?;
                Ok((HostResponse::Git(out), None))
            }
            HostRequest::GitBlob {
                cwd,
                spec,
                max_bytes,
            } => match h.git_blob(&PathBuf::from(cwd), &spec, max_bytes)? {
                Some(bytes) => Ok((HostResponse::GitBlob { present: true }, Some(bytes))),
                None => Ok((HostResponse::GitBlob { present: false }, None)),
            },
            HostRequest::Shells => {
                let inv = h.shells()?;
                Ok((HostResponse::Shells(inv), None))
            }
            HostRequest::AgentEnvironment => {
                let env = h.agent_environment()?;
                Ok((HostResponse::AgentEnvironment(env), None))
            }
            HostRequest::AgentSessions { directory } => {
                let dir = directory.map(PathBuf::from);
                let sessions = h.agent_sessions(dir.as_deref())?;
                let values = sessions
                    .into_iter()
                    .map(|s| {
                        serde_json::to_value(s)
                            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                Ok((HostResponse::AgentSessions(values), None))
            }
            HostRequest::ResolveExecutable { program } => {
                let resolved = h.resolve_executable(&program)?;
                Ok((
                    HostResponse::OptionalPath(resolved.map(|p| p.to_string_lossy().into_owned())),
                    None,
                ))
            }
            HostRequest::SqliteOpen { path } => {
                let opened = h.sqlite_open(&PathBuf::from(path), &SqliteCancel::default())?;
                Ok((HostResponse::SqliteOpened(opened), None))
            }
            HostRequest::SqliteColumns { view, table } => {
                let cols = h.sqlite_columns(view, &table, &SqliteCancel::default())?;
                Ok((HostResponse::SqliteColumns(cols), None))
            }
            HostRequest::SqliteCount { view, query } => {
                let count = h.sqlite_count(view, &query, &SqliteCancel::default())?;
                Ok((HostResponse::SqliteCount(count), None))
            }
            HostRequest::SqlitePage { view, query } => {
                let page = h.sqlite_page(view, &query, &SqliteCancel::default())?;
                Ok((HostResponse::SqlitePage(page), None))
            }
            HostRequest::SqliteValue { view, query, cell } => {
                let value = h.sqlite_value(view, &query, cell, &SqliteCancel::default())?;
                Ok((HostResponse::SqliteValue(value), None))
            }
            HostRequest::SqliteClose { view } => {
                h.sqlite_close(view);
                Ok((HostResponse::Unit, None))
            }
            HostRequest::TerminalListInfo => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "terminal_list_info is handled by the push connection loop",
            )),
        }
    }
}
