//! Explicit wire request dispatch through the negotiated connection.
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;

use crate::core::machine;
use crate::daemon::control::{
    CONTROL_VERSION, ControlClientMsg, ControlReply, ControlRequest, ReplyOk, ServerStatus,
    WireError, WireErrorKind, server_started,
};
use crate::host::{Host, SearchHit};

use super::{Conn, control_endpoint_display};

pub(super) fn read_loop<R: Read>(r: &mut R, conn: &Arc<Conn>) -> io::Result<()> {
    loop {
        let msg = ControlClientMsg::read(r)?;
        match msg {
            ControlClientMsg::Hello(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "control peer sent a second HELLO on an established connection",
                ));
            }
            ControlClientMsg::Request { req_id, req } => submit(conn, req_id, req, Vec::new()),
            ControlClientMsg::RequestBlob { req_id, req, blob } => submit(conn, req_id, req, blob),
            ControlClientMsg::Cancel { req_id } => conn.requests.cancel(req_id),
        }
    }
}

fn submit(conn: &Arc<Conn>, req_id: u64, req: ControlRequest, blob: Vec<u8>) {
    conn.requests.register(req_id);

    let is_bulk = req.is_bulk();
    let job_conn = Arc::clone(conn);
    let pool = if is_bulk { &conn.bulk_pool } else { &conn.pool };
    let queued = pool.submit(move || run_job(&job_conn, req_id, req, blob));
    if !queued {
        let message = if is_bulk {
            "the bulk transfer queue is full; retry after in-flight transfers drain"
        } else {
            "the control server has more requests queued than it will hold"
        };
        conn.requests.finish(
            &conn.sink,
            &conn.watches,
            req_id,
            ControlReply::Err(WireError::new(WireErrorKind::Other, message)),
            Vec::new(),
            false,
            false,
        );
    }
}

fn run_job(conn: &Arc<Conn>, req_id: u64, req: ControlRequest, blob: Vec<u8>) {
    if conn.requests.is_cancelled(req_id) {
        conn.requests.forget(req_id);
        return;
    }

    let wants_blob = req.returns_blob();
    let is_bulk = req.is_bulk();
    let (reply, out_blob) = match run_request(conn, req_id, req, blob) {
        Ok((ok, bytes)) => (ControlReply::Ok(ok), bytes),
        Err(e) => (ControlReply::Err(WireError::from_io(&e)), Vec::new()),
    };
    conn.requests.finish(
        &conn.sink,
        &conn.watches,
        req_id,
        reply,
        out_blob,
        wants_blob,
        is_bulk,
    );
}

fn drop_unsendable_hits(hits: &mut Vec<SearchHit>) {
    let before = hits.len();
    hits.retain(|hit| hit.path.to_str().is_some());
    if hits.len() != before {
        log::debug!(
            "search dropped {} hit(s) whose paths are not UTF-8",
            before - hits.len()
        );
    }
}

/// [`drop_unsendable_hits`] for content hits: a path that is not UTF-8 cannot
/// cross the JSON wire intact, and a hit the client cannot open is worse than
/// one it never sees.
fn drop_unsendable_content_hits(hits: &mut Vec<crate::host::ContentHit>) {
    let before = hits.len();
    hits.retain(|hit| hit.path.to_str().is_some());
    if hits.len() != before {
        log::debug!(
            "content search dropped {} hit(s) whose paths are not UTF-8",
            before - hits.len()
        );
    }
}

fn machine_with_live_panes(conn: &Conn) -> io::Result<machine::Machine> {
    let mut machine = conn.machine()?.machine();
    let Some(panes) = conn.panes.as_ref().map(|p| p.panes()) else {
        return Ok(machine);
    };
    for info in panes {
        let record = match machine.panes.iter_mut().find(|p| p.id == info.pane_id) {
            Some(record) => record,
            None => {
                machine.panes.push(machine::PaneRecord::new(info.pane_id));
                machine.panes.last_mut().expect("record was just inserted")
            }
        };
        record.cwd = info.cwd.map(|p| p.to_string_lossy().into_owned());
        record.title = info.title;
        record.osc_title = info.osc_title;
        record.live = info.alive;
    }
    Ok(machine)
}

fn run_request(
    conn: &Arc<Conn>,
    req_id: u64,
    req: ControlRequest,
    blob: Vec<u8>,
) -> io::Result<(ReplyOk, Vec<u8>)> {
    let h: &dyn Host = &*conn.host;
    let p = |s: &str| PathBuf::from(s);

    Ok(match req {
        ControlRequest::Ping => (ReplyOk::Pong, Vec::new()),
        ControlRequest::HostMetrics => {
            let mut metrics = h.host_metrics()?;
            // Lyrel's own usage rides the same answer as an ignorable field
            // (#377): a host that cannot attribute it leaves it absent, and a
            // client that never heard of it drops it on decode. The reading
            // is sampled on demand, sharing the request's cadence.
            if let Ok(usage) = h.lyrel_usage() {
                metrics.set_lyrel_usage(Some(usage));
            }
            (ReplyOk::HostMetrics(metrics), Vec::new())
        }
        ControlRequest::HostProcs => (ReplyOk::HostProcs(h.host_procs()?), Vec::new()),
        ControlRequest::HostEndProcess { target } => (
            ReplyOk::HostEndProcess(h.host_end_process(target)?),
            Vec::new(),
        ),
        ControlRequest::DirectoryScan { path } => {
            (ReplyOk::DiskUsage(h.disk_usage(&p(&path))?), Vec::new())
        }

        ControlRequest::ReadDir { dir, root } => {
            let root = root.map(|r| p(&r));
            let entries = h.read_dir(&p(&dir), root.as_deref())?;
            (ReplyOk::Entries(entries), Vec::new())
        }
        ControlRequest::Stat { path } => (ReplyOk::Meta(h.stat(&p(&path))?), Vec::new()),
        ControlRequest::Exists { path } => (ReplyOk::Bool(h.exists(&p(&path))), Vec::new()),
        ControlRequest::Canonicalize { path } => {
            let canon = h.canonicalize(&p(&path))?;
            (
                ReplyOk::Path(canon.to_string_lossy().into_owned()),
                Vec::new(),
            )
        }
        ControlRequest::ReadLink { path } => {
            let target = h.read_link(&p(&path))?;
            let target = target.to_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "link target is not valid UTF-8")
            })?;
            (ReplyOk::Path(target.to_owned()), Vec::new())
        }
        ControlRequest::ReadFile { path, max_bytes } => {
            let path = p(&path);
            let bytes = h.read_file(&path, max_bytes)?;
            let meta = h.stat(&path)?;
            (ReplyOk::FileMeta { meta }, bytes)
        }
        ControlRequest::OpenRead { path } => {
            let path = p(&path);
            let reader = h.open_read(&path)?;
            let (session, meta) = conn.read_sessions.open(reader)?;
            (ReplyOk::ReadOpened { session, meta }, Vec::new())
        }
        ControlRequest::OpenReadValidated {
            path,
            if_none_match,
        } => {
            let path = p(&path);
            match h.open_read_validated(&path, if_none_match.as_deref())? {
                crate::host::ValidatedRead::NotModified { meta, etag } => {
                    (ReplyOk::ReadNotModified { meta, etag }, Vec::new())
                }
                crate::host::ValidatedRead::Modified { reader, etag } => {
                    let (session, meta) = conn.read_sessions.open(reader)?;
                    (
                        ReplyOk::ReadValidatedOpened {
                            session,
                            meta,
                            etag,
                        },
                        Vec::new(),
                    )
                }
            }
        }
        ControlRequest::ReadChunk { session, max_bytes } => {
            let (meta, bytes) = conn.read_sessions.read(session, max_bytes)?;
            (ReplyOk::FileMeta { meta }, bytes)
        }
        ControlRequest::CloseRead { session } => {
            conn.read_sessions.close(session);
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::Sqlite { request } => {
            // The operation's own token is the interrupt target: a CANCEL for
            // this req_id stops the statement this request started, and no
            // other request on the same read view.
            let cancel = crate::host::sqlite::SqliteCancel::new();
            conn.requests.set_interrupt(req_id, {
                let cancel = cancel.clone();
                Arc::new(move || cancel.cancel())
            });
            let reply = run_sqlite(conn, *request, &cancel)?;
            (ReplyOk::Sqlite(Box::new(reply)), Vec::new())
        }
        ControlRequest::Search {
            roots,
            query,
            limit,
            max_dirs,
            show_hidden,
        } => {
            let roots: Vec<PathBuf> = roots.iter().map(|r| p(r)).collect();
            let mut hits = h.search(
                &roots,
                &query,
                clamp_usize(limit),
                clamp_usize(max_dirs),
                show_hidden,
            )?;
            drop_unsendable_hits(&mut hits);
            (ReplyOk::Hits(hits), Vec::new())
        }
        ControlRequest::SearchContent {
            roots,
            query,
            limits,
        } => {
            let roots: Vec<PathBuf> = roots.iter().map(|r| p(r)).collect();
            let mut found = h.search_content(&roots, &query, &limits)?;
            drop_unsendable_content_hits(&mut found.hits);
            (ReplyOk::ContentHits(found), Vec::new())
        }

        ControlRequest::WriteFile(target) => {
            use lyrel_protocol::daemon::control::FileWriteTarget;
            let reply = match target {
                FileWriteTarget::Unconditional { path } => {
                    ReplyOk::Meta(h.write_file(&p(&path), &blob)?)
                }
                FileWriteTarget::Conditional {
                    document_path,
                    baseline,
                } => {
                    let result = h.write_document(&p(&document_path), &blob, baseline)?;
                    ReplyOk::Path(serde_json::to_string(&result).map_err(io::Error::other)?)
                }
            };
            (reply, Vec::new())
        }
        ControlRequest::OpenWrite { path } => {
            let writer = h.open_write(&p(&path))?;
            let session = conn.write_sessions.open(writer)?;
            (ReplyOk::WriteOpened { session }, Vec::new())
        }
        ControlRequest::WriteChunk { session } => {
            conn.write_sessions.write(session, &blob)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::CommitWrite { session } => {
            let meta = conn.write_sessions.commit(session)?;
            (ReplyOk::Meta(meta), Vec::new())
        }
        ControlRequest::CancelWrite { session } => {
            conn.write_sessions.cancel(session);
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::CopyPath { from, to } => {
            h.copy_path(&p(&from), &p(&to))?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::CreateFileNew { path } => {
            h.create_file_new(&p(&path))?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::CreateDir { path, recursive } => {
            h.create_dir(&p(&path), recursive)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::Rename { from, to } => {
            h.rename(&p(&from), &p(&to))?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::Remove { path, recursive } => {
            h.remove(&p(&path), recursive)?;
            (ReplyOk::Unit, Vec::new())
        }

        ControlRequest::RepoRoot { path } => {
            let root = h.repo_root(&p(&path))?;
            (
                ReplyOk::OptPath(root.map(|r| r.to_string_lossy().into_owned())),
                Vec::new(),
            )
        }
        ControlRequest::Git { cwd, args } => {
            let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
            (ReplyOk::Output(h.git(&p(&cwd), &borrowed)?), Vec::new())
        }
        ControlRequest::GitStream { id, cwd, args } => {
            conn.git_streams
                .start(&conn.host, &conn.sink, id, p(&cwd), args);
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::GitBlob {
            cwd,
            spec,
            max_bytes,
        } => match conn.host.git_blob(&p(&cwd), &spec, max_bytes)? {
            Some(bytes) => (
                ReplyOk::GitBlob {
                    present: true,
                    len: bytes.len() as u64,
                },
                bytes,
            ),
            None => (
                ReplyOk::GitBlob {
                    present: false,
                    len: 0,
                },
                Vec::new(),
            ),
        },

        ControlRequest::Shells => (ReplyOk::Shells(h.shells()?), Vec::new()),
        ControlRequest::AgentSessions { directory } => (
            ReplyOk::AgentSessions(
                h.agent_sessions(directory.as_deref().map(std::path::Path::new))?,
            ),
            Vec::new(),
        ),
        ControlRequest::SessionOperation { request } => (
            ReplyOk::SessionOperation(Box::new(h.session_operation(&request))),
            Vec::new(),
        ),
        ControlRequest::OpenCodeSessions { request } => (
            ReplyOk::OpenCodeSessions(Box::new(h.opencode_sessions(&request))),
            Vec::new(),
        ),
        ControlRequest::OpenCodeStatistics { request } => (
            ReplyOk::OpenCodeStatistics(Box::new(h.opencode_statistics(&request))),
            Vec::new(),
        ),
        ControlRequest::HermesSessions { request } => (
            ReplyOk::HermesSessions(Box::new(h.hermes_sessions(&request))),
            Vec::new(),
        ),
        ControlRequest::HermesStatistics { request } => (
            ReplyOk::HermesStatistics(Box::new(h.hermes_statistics(&request))),
            Vec::new(),
        ),
        ControlRequest::SessionBatch { request } => (
            ReplyOk::SessionBatch(Box::new(h.session_batch(&request))),
            Vec::new(),
        ),

        ControlRequest::WatchOpen { dirs } => {
            let id = conn.watches.open(&conn.host, req_id, &paths(&dirs))?;
            (ReplyOk::WatchId(id), Vec::new())
        }
        ControlRequest::WatchSet { id, dirs } => {
            conn.watches.set_dirs(id, &paths(&dirs))?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::WatchClose { id } => {
            conn.watches.close(id);
            (ReplyOk::Unit, Vec::new())
        }

        ControlRequest::ResolveExecutable { program } => {
            let found = h
                .resolve_executable(&program)?
                .map(|path| path.to_string_lossy().into_owned());
            (ReplyOk::OptPath(found), Vec::new())
        }
        ControlRequest::StdioSpawn {
            id,
            program,
            args,
            cwd,
            env,
        } => {
            let spec = crate::host::StdioProcessSpec {
                program,
                args,
                cwd: cwd.map(|c| p(&c)),
                env,
            };
            let (id, pid) = conn.stdio_processes.spawn(h, &conn.sink, id, spec)?;
            (ReplyOk::StdioSpawned { id, pid }, Vec::new())
        }
        ControlRequest::StdioWrite { id } => {
            conn.stdio_processes.write_stdin(id, &blob)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::StdioCloseStdin { id } => {
            conn.stdio_processes.close_stdin(id)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::StdioCredit { id, bytes } => {
            conn.stdio_processes.credit(id, bytes);
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::StdioClose { id } => {
            conn.stdio_processes.close(id);
            (ReplyOk::Unit, Vec::new())
        }

        ControlRequest::WorkspaceAttach { id } => (
            ReplyOk::Attached {
                took_over_from: conn.identity.attach(conn.machine.as_deref(), &id, false)?,
            },
            Vec::new(),
        ),
        ControlRequest::WorkspaceDetach { id } => {
            conn.identity.detach(conn.machine.as_deref(), &id)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::GuiOpen {
            path,
            workspace,
            machine,
        } => (
            ReplyOk::Bool(conn.identity.open_gui(path, workspace, machine)),
            Vec::new(),
        ),
        ControlRequest::PreviewOpen {
            pane,
            url,
            scratch,
            file,
        } => {
            // The owning daemon is the authority on which workspace a pane
            // belongs to. A caller never supplies one, so a preview cannot be
            // steered into another window.
            let tree = conn.machine()?.machine();
            let workspace = tree
                .workspaces
                .iter()
                .find(|workspace| workspace.tabs.iter().any(|tab| tab.root.contains(pane)))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("no pane %{pane} on this machine"),
                    )
                })?;
            // A pane the tree still remembers but the process has ended is
            // no preview target either: the feedback would have nowhere to
            // go.
            let live_panes = conn.panes.as_ref().map(|directory| directory.panes());
            if let Some(panes) = &live_panes
                && !panes.iter().any(|info| info.pane_id == pane && info.alive)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("pane %{pane} is not running on this machine"),
                ));
            }
            let (resolved_url, resolved_file) = if let Some(raw_file) = file {
                let canonical =
                    resolve_preview_html_file(h, &tree, live_panes.as_deref(), pane, &raw_file)?;
                (String::new(), Some(canonical))
            } else {
                let url = url.trim();
                if !lyrel_protocol::core::web::is_preview_address(url) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "an agent preview needs an absolute http(s) URL",
                    ));
                }
                (url.to_string(), None)
            };
            let scratch = if scratch.trim().is_empty() {
                preview_scratch_dir()
            } else {
                scratch.trim().to_string()
            };
            if !h.is_absolute(&p(&scratch)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the preview scratch directory must be absolute on this machine",
                ));
            }
            // Delivery is targeted to the one link that holds this
            // workspace and negotiated preview support; `false` means there
            // is no eligible GUI and nothing was broadcast.
            let delivered = conn.identity.preview_open(
                &workspace.id.to_string(),
                pane,
                &resolved_url,
                resolved_file.as_deref(),
                &scratch,
            );
            (ReplyOk::Bool(delivered), Vec::new())
        }
        ControlRequest::BrowserOpen { pane, url, client } => {
            let tree = conn.machine()?.machine();
            let workspace = tree
                .workspaces
                .iter()
                .find(|workspace| workspace.tabs.iter().any(|tab| tab.root.contains(pane)))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("no pane %{pane} on this machine"),
                    )
                })?;
            let live_panes = conn.panes.as_ref().map(|directory| directory.panes());
            if let Some(panes) = &live_panes
                && !panes.iter().any(|info| info.pane_id == pane && info.alive)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("pane %{pane} is not running on this machine"),
                ));
            }
            let url = url.trim();
            if !lyrel_protocol::core::web::is_preview_address(url) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "browser hand-off requires an absolute http(s) URL",
                ));
            }
            let outcome =
                conn.identity
                    .browser_open(&workspace.id.to_string(), pane, url, client.as_deref());
            (ReplyOk::BrowserOpen(outcome), Vec::new())
        }

        ControlRequest::MachineGet => (
            ReplyOk::MachineTree(Box::new(machine_with_live_panes(conn)?)),
            Vec::new(),
        ),
        ControlRequest::WorkspaceTree {
            workspace,
            workbench,
        } => {
            use lyrel_protocol::daemon::control::WorkbenchCommand;
            let machine = conn.machine()?;
            let reply = match workbench {
                None => ReplyOk::WorkspaceTree(Box::new(machine.workspace(workspace)?)),
                Some(WorkbenchCommand::Get) => ReplyOk::Path(
                    serde_json::to_string(&machine.workbench_layout(workspace)?)
                        .map_err(io::Error::other)?,
                ),
                Some(WorkbenchCommand::Change(change)) => {
                    let receipt = machine.change_workbench_layout(
                        workspace,
                        conn.identity.workbench_client(),
                        *change,
                        conn.machine_origin,
                    )?;
                    ReplyOk::Path(serde_json::to_string(&receipt).map_err(io::Error::other)?)
                }
            };
            (reply, Vec::new())
        }
        ControlRequest::WorkspaceSidecarGet { remote } => (
            ReplyOk::WorkspaceSidecar(conn.machine()?.sidecar_snapshot(&remote).map(Box::new)),
            Vec::new(),
        ),
        ControlRequest::WorkspaceSidecarApply {
            remote,
            updates,
            panes,
        } => {
            let closed = conn.machine()?.sidecar_apply(
                remote.clone(),
                updates,
                panes,
                conn.machine_origin,
            )?;
            if let Some(directory) = conn.panes.as_ref() {
                for pane in closed {
                    directory.close_pane(pane);
                }
            }
            (
                ReplyOk::WorkspaceSidecar(conn.machine()?.sidecar_snapshot(&remote).map(Box::new)),
                Vec::new(),
            )
        }
        ControlRequest::WorkspaceCreate { name, workspace } => (
            ReplyOk::WorkspaceTree(Box::new(conn.machine()?.workspace_create(
                workspace,
                name,
                conn.machine_origin,
            )?)),
            Vec::new(),
        ),
        ControlRequest::WorkspaceRename { workspace, name } => {
            conn.machine()?
                .workspace_rename(workspace, name, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::WorkspaceRemove { workspace } => {
            let store = conn.machine()?;
            let panes = conn
                .identity
                .remove_workspace(store, workspace, conn.machine_origin)?;
            (ReplyOk::Panes(panes), Vec::new())
        }
        ControlRequest::WorkspaceStop { workspace } => {
            let Some(directory) = conn.panes.as_ref() else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this peer serves no panes, so it cannot stop a workspace",
                ));
            };
            let machine = conn.machine()?;
            let tabs = machine.workspace_active_tabs(workspace)?;
            // Phase 1: save terminal history for every live pane in the
            // workspace before marking tabs hibernated or stopping processes.
            for (_tab, panes) in &tabs {
                for pane in panes {
                    directory.save_pane_scrollback(*pane).map_err(|err| {
                        io::Error::new(
                            err.kind(),
                            format!("failed to save terminal history for pane {pane}: {err}"),
                        )
                    })?;
                }
            }
            // Phase 2: mark each tab hibernated (keeping the workspace and tab
            // layout intact) and stop its panes.
            let mut stopped = Vec::new();
            for (tab, saved_panes) in &tabs {
                let committed =
                    machine.tab_set_hibernated(workspace, *tab, true, conn.machine_origin)?;
                for pane in &committed {
                    if !saved_panes.contains(pane) {
                        let _ = directory.save_pane_scrollback(*pane);
                    }
                    directory.stop_hibernated_pane(*pane);
                    stopped.push(*pane);
                }
            }
            (ReplyOk::Panes(stopped), Vec::new())
        }
        ControlRequest::WorkspaceTouch { workspace } => {
            conn.machine()?
                .workspace_touch(workspace, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::WorkspaceSetActiveTab { workspace, tab } => {
            conn.machine()?
                .workspace_set_active_tab(workspace, tab, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::TabCreate {
            workspace,
            at,
            pane,
            tab,
            focus,
        } => (
            ReplyOk::TabTree(Box::new(conn.machine()?.tab_create_with_focus(
                workspace,
                at.map(clamp_usize),
                pane,
                tab,
                focus,
                conn.machine_origin,
            )?)),
            Vec::new(),
        ),
        ControlRequest::TabClose { workspace, tab } => (
            ReplyOk::Panes(
                conn.machine()?
                    .tab_close(workspace, tab, conn.machine_origin)?,
            ),
            Vec::new(),
        ),
        ControlRequest::TabCloseRemembered {
            workspace,
            tab,
            panes,
        } => {
            let Some(directory) = conn.panes.as_ref() else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this peer serves no panes, so it cannot keep a closed tab to reopen",
                ));
            };
            let closed = conn.machine()?.tab_close_remembered(
                workspace,
                tab,
                &panes,
                crate::core::machine::unix_now(),
                conn.machine_origin,
            )?;
            // After the entry is in the tree, for the reason a sleeping tab's
            // panes are stopped after its mark: a pane stopped first reads, to
            // anyone looking in between, as one that died with nothing to
            // restore it for — and the sweeps take its screen.
            for pane in &closed.stopped {
                directory.hibernate_pane(*pane);
            }
            for pane in closed.strays.iter().chain(&closed.dropped) {
                directory.close_pane(*pane);
            }
            (ReplyOk::Panes(closed.stopped), Vec::new())
        }
        ControlRequest::TabClosePending {
            workspace,
            tab,
            panes,
        } => {
            let Some(directory) = conn.panes.as_ref() else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this peer serves no panes, so it cannot retain a pending-close tab",
                ));
            };
            let (entry, strays) = conn.machine()?.tab_close_pending(
                workspace,
                tab,
                &panes,
                crate::core::machine::unix_now(),
                std::time::Instant::now(),
                conn.machine_origin,
            )?;
            for pane in strays {
                directory.close_pane(pane);
            }
            (ReplyOk::PendingClose(Box::new(entry)), Vec::new())
        }
        ControlRequest::PaneClosePending { workspace, pane } => {
            if conn.panes.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this peer serves no panes, so it cannot retain a pending-close pane",
                ));
            }
            let entry = conn.machine()?.pane_close_pending(
                workspace,
                pane,
                crate::core::machine::unix_now(),
                std::time::Instant::now(),
                conn.machine_origin,
            )?;
            (ReplyOk::PendingClose(Box::new(entry)), Vec::new())
        }
        ControlRequest::PendingCloseList { workspace } => {
            let (entries, expired) = conn.machine()?.pending_close_list(
                workspace,
                crate::core::machine::unix_now(),
                std::time::Instant::now(),
            )?;
            finalize_expired_pending_closes(conn.panes.as_deref(), &expired);
            (ReplyOk::PendingCloses(entries), Vec::new())
        }
        ControlRequest::UndoClose { workspace, id } => {
            let (undone, expired) = conn.machine()?.undo_close(
                workspace,
                id,
                crate::core::machine::unix_now(),
                std::time::Instant::now(),
                conn.machine_origin,
            )?;
            finalize_expired_pending_closes(conn.panes.as_deref(), &expired);
            (ReplyOk::UndoneClose(undone.map(Box::new)), Vec::new())
        }
        ControlRequest::TabReopen { workspace, tab } => {
            let now_unix = crate::core::machine::unix_now();
            let expired = conn
                .machine()?
                .expire_pending_closes(now_unix, std::time::Instant::now());
            finalize_expired_pending_closes(conn.panes.as_deref(), &expired);
            let (reopened, dropped) =
                conn.machine()?
                    .tab_reopen(workspace, tab, now_unix, conn.machine_origin)?;
            if let Some(directory) = conn.panes.as_ref() {
                for pane in &dropped {
                    directory.close_pane(*pane);
                }
            }
            (ReplyOk::ReopenedTab(reopened.map(Box::new)), Vec::new())
        }
        ControlRequest::TabAcceptReopen {
            workspace,
            tab,
            attempt,
            at,
        } => (
            ReplyOk::ReopenedTab(Some(Box::new(conn.machine()?.tab_accept_reopen(
                workspace,
                tab,
                attempt,
                clamp_usize(at),
                crate::core::machine::unix_now(),
                conn.machine_origin,
            )?))),
            Vec::new(),
        ),
        ControlRequest::TabFinishReopen { workspace, attempt } => {
            conn.machine()?
                .tab_finish_reopen(workspace, attempt, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::TabRename {
            workspace,
            tab,
            name,
        } => {
            conn.machine()?
                .tab_rename(workspace, tab, name, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::TabMove { workspace, tab, to } => {
            conn.machine()?
                .tab_move(workspace, tab, clamp_usize(to), conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::TabMoveToWorkspace { from, to, tab, at } => {
            conn.machine()?.tab_move_to_workspace(
                from,
                to,
                tab,
                at.map(clamp_usize),
                conn.machine_origin,
            )?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::TabSetGroup {
            workspace,
            tab,
            group,
            last_auto,
        } => {
            conn.machine()?
                .tab_set_group(workspace, tab, group, last_auto, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::WorkspaceSetGroups { workspace, groups } => {
            conn.machine()?
                .workspace_set_groups(workspace, groups, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::TabSetHibernated {
            workspace,
            tab,
            hibernated,
        } => {
            let Some(directory) = conn.panes.as_ref() else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this peer serves no panes, so it cannot put a tab to sleep",
                ));
            };
            let machine = conn.machine()?;
            if hibernated {
                let (panes, already_hibernated) = machine.tab_hibernation_panes(workspace, tab)?;
                if already_hibernated {
                    return Ok((ReplyOk::Panes(panes), Vec::new()));
                }
                // Phase 1: save terminal history for every pane in the tab
                // before marking the tab asleep or stopping any process.
                for pane in &panes {
                    directory.save_pane_scrollback(*pane).map_err(|err| {
                        io::Error::new(
                            err.kind(),
                            format!("failed to save terminal history for pane {pane}: {err}"),
                        )
                    })?;
                }
                // Phase 2: mark the tab asleep first (so a reader in between
                // never mistakes stopped panes for dead ones), then stop them.
                let committed =
                    machine.tab_set_hibernated(workspace, tab, true, conn.machine_origin)?;
                for pane in &committed {
                    if !panes.contains(pane) {
                        let _ = directory.save_pane_scrollback(*pane);
                    }
                    directory.stop_hibernated_pane(*pane);
                }
                (ReplyOk::Panes(committed), Vec::new())
            } else {
                let panes =
                    machine.tab_set_hibernated(workspace, tab, false, conn.machine_origin)?;
                (ReplyOk::Panes(panes), Vec::new())
            }
        }
        ControlRequest::PaneSplit {
            workspace,
            pane,
            axis,
            ratio,
            new,
            first,
            focus,
        } => {
            conn.machine()?.pane_split(
                workspace,
                pane,
                machine::PaneSplitSpec {
                    axis,
                    ratio,
                    new,
                    first,
                    focus,
                },
                conn.machine_origin,
            )?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::PaneClose { workspace, pane } => (
            ReplyOk::Panes(
                conn.machine()?
                    .pane_close(workspace, pane, conn.machine_origin)?,
            ),
            Vec::new(),
        ),
        ControlRequest::PaneSetPresentation {
            workspace,
            pane,
            pip,
            fallback,
            restore,
        } => {
            conn.machine()?.pane_set_presentation(
                workspace,
                pane,
                pip,
                fallback,
                restore,
                conn.machine_origin,
            )?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::PanePark {
            workspace,
            pane,
            restore,
        } => {
            conn.machine()?
                .pane_park(workspace, pane, restore, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::PaneRestore {
            workspace,
            pane,
            fallback,
        } => {
            conn.machine()?
                .pane_restore(workspace, pane, fallback, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::PaneSetPipGeometry {
            workspace,
            pane,
            geometry,
        } => {
            conn.machine()?.pane_set_pip_geometry(
                workspace,
                pane,
                geometry,
                conn.machine_origin,
            )?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::PaneSetRatio {
            workspace,
            tab,
            path,
            ratio,
        } => {
            conn.machine()?
                .pane_set_ratio(workspace, tab, path, ratio, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::PaneMove {
            workspace,
            pane,
            to,
            axis,
            first,
        } => {
            conn.machine()?
                .pane_move(workspace, pane, to, axis, first, conn.machine_origin)?;
            (ReplyOk::Unit, Vec::new())
        }
        ControlRequest::PaneReplace {
            workspace,
            old,
            new,
        } => {
            conn.machine()?.pane_replace(
                workspace,
                old,
                new,
                conn.machine_origin,
                |old, new| {
                    if conn.panes.is_some() {
                        crate::daemon::scrollback::retain_for_successor(old, new)?;
                    }
                    Ok(())
                },
            )?;
            (ReplyOk::Unit, Vec::new())
        }

        ControlRequest::AgentStates => (
            ReplyOk::AgentStates(
                conn.panes
                    .as_ref()
                    .map(|p| p.agent_states())
                    .unwrap_or_default(),
            ),
            Vec::new(),
        ),
        ControlRequest::PaneProcs { pane_id } => (
            ReplyOk::PaneProcs(
                conn.panes
                    .as_ref()
                    .map(|p| p.pane_procs(pane_id))
                    .unwrap_or_default(),
            ),
            Vec::new(),
        ),
        ControlRequest::PaneEndProcessPlan {
            pane_id,
            pid,
            started,
        } => {
            let panes = conn.panes.as_ref().ok_or_else(|| {
                io::Error::new(io::ErrorKind::Unsupported, "this server serves no panes")
            })?;
            let plan = panes
                .pane_end_process_plan(pane_id, pid, started)
                .map_err(|message| io::Error::new(io::ErrorKind::NotFound, message))?;
            (ReplyOk::EndProcessPlan(plan), Vec::new())
        }
        ControlRequest::PaneEndProcess { pane_id, scope } => {
            let panes = conn.panes.as_ref().ok_or_else(|| {
                io::Error::new(io::ErrorKind::Unsupported, "this server serves no panes")
            })?;
            (
                ReplyOk::EndProcessReport(panes.pane_end_process(pane_id, &scope)),
                Vec::new(),
            )
        }
        ControlRequest::RequestAttachTickets { pane_ids } => {
            let panes = conn.panes.as_ref().ok_or_else(|| {
                io::Error::new(io::ErrorKind::Unsupported, "this server serves no panes")
            })?;
            (
                ReplyOk::AttachTickets(panes.issue_attach_tickets(&pane_ids)),
                Vec::new(),
            )
        }
        ControlRequest::Routes => (
            ReplyOk::Routes(crate::daemon::ssh::SshManager::global().routes()),
            Vec::new(),
        ),
        ControlRequest::MachineConnect { profile } => (
            ReplyOk::Route(crate::daemon::ssh::SshManager::global().connect_profile(&profile)?),
            Vec::new(),
        ),
        ControlRequest::MachineDisconnect { machine } => (
            ReplyOk::Route(crate::daemon::ssh::SshManager::global().disconnect_machine(&machine)?),
            Vec::new(),
        ),
        ControlRequest::Status => (
            ReplyOk::Status(ServerStatus {
                pid: std::process::id(),
                uptime_secs: server_started().elapsed().as_secs(),
                panes: conn.panes.as_ref().map(|p| p.pane_count()).unwrap_or(0),
                control_version: CONTROL_VERSION,
                protocol_version: crate::daemon::protocol::PROTOCOL_VERSION,
                build: env!("CARGO_PKG_VERSION").to_string(),
                socket: control_endpoint_display(),
            }),
            Vec::new(),
        ),
    })
}

/// One SQLite operation against the Host this connection serves.
///
/// Read views are tracked per connection: a view opened here is addressable
/// only from here, and all of them close when the link ends. The request
/// never carries SQL; the Host validates every identifier against the view's
/// own schema.
fn run_sqlite(
    conn: &Arc<Conn>,
    request: crate::host::sqlite::SqliteRequest,
    cancel: &crate::host::sqlite::SqliteCancel,
) -> io::Result<crate::host::sqlite::SqliteReply> {
    use crate::host::sqlite::{SqliteReply, SqliteRequest as R, SqliteValue};
    let h: &dyn Host = &*conn.host;
    match request {
        R::Open { path } => {
            {
                let views = conn.sqlite_views.lock().unwrap_or_else(|e| e.into_inner());
                if views.len() >= super::MAX_SQLITE_VIEWS {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!(
                            "this connection already holds {} SQLite read views; close one before opening another",
                            super::MAX_SQLITE_VIEWS
                        ),
                    ));
                }
            }
            let opened = h.sqlite_open(std::path::Path::new(&path), cancel)?;
            conn.sqlite_views
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(opened.view);
            Ok(SqliteReply::Opened(opened))
        }
        R::Close { view } => {
            let tracked = conn
                .sqlite_views
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&view);
            if tracked {
                h.sqlite_close(view);
            }
            Ok(SqliteReply::Closed)
        }
        R::Columns { view, table } => {
            tracked_view(conn, view)?;
            Ok(SqliteReply::Columns(
                h.sqlite_columns(view, &table, cancel)?,
            ))
        }
        R::Count { view, query } => {
            tracked_view(conn, view)?;
            Ok(SqliteReply::Count(h.sqlite_count(view, &query, cancel)?))
        }
        R::Page { view, query } => {
            tracked_view(conn, view)?;
            Ok(SqliteReply::Page(h.sqlite_page(view, &query, cancel)?))
        }
        R::Value {
            view,
            query,
            row,
            column,
            offset,
            max_bytes,
        } => {
            tracked_view(conn, view)?;
            let value: SqliteValue = h.sqlite_value(
                view,
                &query,
                crate::host::sqlite::SqliteCellRead {
                    row,
                    column,
                    offset,
                    max_bytes,
                },
                cancel,
            )?;
            Ok(SqliteReply::Value(value))
        }
    }
}

/// A view id is only meaningful for the connection that opened it.
fn tracked_view(conn: &Conn, view: u64) -> io::Result<()> {
    if conn
        .sqlite_views
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&view)
    {
        Ok(())
    } else {
        Err(crate::host::sqlite::stale_view(view))
    }
}

/// Resolves, verifies, and canonicalizes a workspace HTML file preview target
/// against `pane`'s working directory on the owning Host (#424).
fn resolve_preview_html_file(
    h: &dyn Host,
    tree: &machine::Machine,
    live_panes: Option<&[crate::daemon::protocol::PaneInfo]>,
    pane: u64,
    raw_file: &str,
) -> io::Result<String> {
    let raw_file = raw_file.trim();
    if raw_file.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "an HTML preview file path cannot be empty",
        ));
    }
    let raw_path = PathBuf::from(raw_file);
    let resolved = if h.is_absolute(&raw_path) {
        if h.separator() == '\\' {
            PathBuf::from(raw_file.replace('/', "\\"))
        } else {
            raw_path
        }
    } else {
        let live_cwd = live_panes
            .and_then(|panes| panes.iter().find(|info| info.pane_id == pane))
            .and_then(|info| info.cwd.as_ref())
            .filter(|cwd| !cwd.as_os_str().is_empty())
            .cloned();
        let cwd = live_cwd
            .or_else(|| {
                tree.panes
                    .iter()
                    .find(|record| record.id == pane)
                    .and_then(|record| record.cwd.as_deref())
                    .map(str::trim)
                    .filter(|cwd| !cwd.is_empty())
                    .map(PathBuf::from)
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("pane %{pane} has no working directory to resolve '{raw_file}'"),
                )
            })?;
        let rel = if h.separator() == '\\' {
            raw_file.replace('/', "\\")
        } else {
            raw_file.to_string()
        };
        h.join(&cwd, &rel)
    };

    if !lyrel_protocol::core::web::is_html_preview_path(&resolved) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only .html, .htm, and .xhtml files can be previewed (non-HTML local files are not allowed)",
        ));
    }
    let meta = h.stat(&resolved)?;
    if meta.is_dir {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a directory, not an HTML file", resolved.display()),
        ));
    }
    let canonical = h.canonicalize(&resolved)?;
    if !lyrel_protocol::core::web::is_html_preview_path(&canonical) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only .html, .htm, and .xhtml files can be previewed (symlink target is not an HTML file)",
        ));
    }
    Ok(canonical.to_string_lossy().into_owned())
}

/// The screenshot directory the daemon offers when a caller names none. It
/// is on this machine by construction, which is the only place the explicit
/// share action can write through the pane's Host (#393).
fn preview_scratch_dir() -> String {
    std::env::temp_dir()
        .join("lyrel")
        .join("previews")
        .to_string_lossy()
        .into_owned()
}

fn paths(v: &[String]) -> Vec<PathBuf> {
    v.iter().map(PathBuf::from).collect()
}

fn finalize_expired_pending_closes(
    directory: Option<&dyn super::PaneDirectory>,
    expired: &machine::PendingCloseExpired,
) {
    let Some(directory) = directory else {
        return;
    };
    for pane in &expired.hibernated {
        directory.hibernate_pane(*pane);
    }
    for pane in &expired.killed {
        directory.close_pane(*pane);
    }
}

fn clamp_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod aggregate_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(all(test, unix))]
mod unix_tests;
