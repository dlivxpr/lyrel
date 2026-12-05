//! Thin [`Host`] adapter over [`crate::client::ControlClient`].
//!
//! Lets thin clients such as `lyrel-cli` run host-backed workflows (worktree
//! management, remote coding-agent hook inspection) against a routed remote
//! `lyrel-server` without linking `lyrel-core`, SSH, Tokio, SQLite, or PTY
//! crates.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::client::ControlClient;
use crate::daemon::control::{ControlHelloOk, ControlRequest, ReplyOk, feature};
use crate::host::{
    ContentLimits, ContentQuery, ContentResults, Entry, Host, HostId, HostRead, HostWrite, Meta,
    Output, SearchHit, SharedHost, ShellInventory, ValidatedRead, WatchSub, guard_off_ui,
    is_agent_environment_key,
};

/// A synchronous, zero-extra-dependency [`Host`] backed by an existing
/// [`ControlClient`] link.
pub struct ControlHost {
    id: HostId,
    client: Arc<ControlClient>,
}

impl ControlHost {
    pub fn new(id: HostId, client: Arc<ControlClient>) -> Arc<ControlHost> {
        Arc::new(ControlHost { id, client })
    }

    pub fn peer(&self) -> &ControlHelloOk {
        self.client.hello()
    }

    pub fn home(&self) -> PathBuf {
        PathBuf::from(&self.client.hello().home)
    }

    pub fn into_shared(self: Arc<Self>) -> SharedHost {
        self
    }

    fn expect_unit(&self, req: ControlRequest) -> io::Result<()> {
        match self.client.request(req)? {
            ReplyOk::Unit => Ok(()),
            other => Err(wrong_shape("an empty acknowledgement", &other)),
        }
    }
}

fn wire_path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn wire_paths(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| wire_path(p)).collect()
}

fn wrong_shape(expected: &str, got: &ReplyOk) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("control peer answered with {got:?} where {expected} was required"),
    )
}

impl Host for ControlHost {
    fn id(&self) -> HostId {
        self.id
    }

    fn os(&self) -> Option<&str> {
        self.client.hello().os.as_deref()
    }

    fn separator(&self) -> char {
        self.client.hello().separator
    }

    fn is_absolute(&self, p: &Path) -> bool {
        super::path::is_absolute(p, self.separator())
    }

    fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
        guard_off_ui();
        match self.client.request(ControlRequest::ReadDir {
            dir: wire_path(dir),
            root: root.map(wire_path),
        })? {
            ReplyOk::Entries(entries) => Ok(entries),
            other => Err(wrong_shape("a directory listing", &other)),
        }
    }

    fn stat(&self, p: &Path) -> io::Result<Meta> {
        guard_off_ui();
        match self
            .client
            .request(ControlRequest::Stat { path: wire_path(p) })?
        {
            ReplyOk::Meta(meta) => Ok(meta),
            other => Err(wrong_shape("file metadata", &other)),
        }
    }

    fn exists(&self, p: &Path) -> bool {
        guard_off_ui();
        matches!(
            self.client
                .request(ControlRequest::Exists { path: wire_path(p) }),
            Ok(ReplyOk::Bool(true))
        )
    }

    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        guard_off_ui();
        let got = self.client.request_full(
            ControlRequest::ReadFile {
                path: wire_path(p),
                max_bytes,
            },
            &[],
        )?;
        match got.reply {
            ReplyOk::FileMeta { .. } => Ok(got.blob),
            other => Err(wrong_shape("file contents", &other)),
        }
    }

    fn open_read(&self, p: &Path) -> io::Result<Box<dyn HostRead>> {
        guard_off_ui();
        if !self.peer().has_feature(feature::FILE_RANGE) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the lyrel-server on this host (build {}) cannot stream one file version; update lyrel-server",
                    self.peer().build
                ),
            ));
        }
        match self
            .client
            .request(ControlRequest::OpenRead { path: wire_path(p) })?
        {
            ReplyOk::ReadOpened { session, meta } => Ok(Box::new(ControlRead {
                client: Arc::clone(&self.client),
                session,
                meta,
                offset: 0,
                closed: false,
            })),
            other => Err(wrong_shape("an opened read session", &other)),
        }
    }

    fn open_read_validated(
        &self,
        p: &Path,
        if_none_match: Option<&str>,
    ) -> io::Result<ValidatedRead> {
        guard_off_ui();
        if !self.peer().has_feature(feature::BULK_TRANSFER) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the lyrel-server on this host (build {}) cannot validate downloads with ETag; update lyrel-server",
                    self.peer().build
                ),
            ));
        }
        match self.client.request(ControlRequest::OpenReadValidated {
            path: wire_path(p),
            if_none_match: if_none_match.map(str::to_string),
        })? {
            ReplyOk::ReadNotModified { meta, etag } => {
                Ok(ValidatedRead::NotModified { meta, etag })
            }
            ReplyOk::ReadValidatedOpened {
                session,
                meta,
                etag,
            } => Ok(ValidatedRead::Modified {
                reader: Box::new(ControlRead {
                    client: Arc::clone(&self.client),
                    session,
                    meta,
                    offset: 0,
                    closed: false,
                }),
                etag,
            }),
            other => Err(wrong_shape("a validated read reply", &other)),
        }
    }

    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        guard_off_ui();
        match self
            .client
            .request(ControlRequest::Canonicalize { path: wire_path(p) })?
        {
            ReplyOk::Path(path) => Ok(PathBuf::from(path)),
            other => Err(wrong_shape("a canonical path", &other)),
        }
    }

    fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        guard_off_ui();
        if !self.peer().has_feature(feature::READ_LINK) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the lyrel-server on this host (build {}) cannot read link targets; update lyrel-server",
                    self.peer().build
                ),
            ));
        }
        match self
            .client
            .request(ControlRequest::ReadLink { path: wire_path(p) })?
        {
            ReplyOk::Path(target) => Ok(PathBuf::from(target)),
            other => Err(wrong_shape("a raw link target", &other)),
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
        guard_off_ui();
        match self.client.request(ControlRequest::Search {
            roots: wire_paths(roots),
            query: query.to_string(),
            limit: limit as u64,
            max_dirs: max_dirs as u64,
            show_hidden,
        })? {
            ReplyOk::Hits(hits) => Ok(hits),
            other => Err(wrong_shape("search hits", &other)),
        }
    }

    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &ContentQuery,
        limits: &ContentLimits,
    ) -> io::Result<ContentResults> {
        guard_off_ui();
        if !self.peer().has_feature(feature::CONTENT_SEARCH) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the lyrel-server on this host (build {}) cannot search file contents",
                    self.peer().build
                ),
            ));
        }
        match self.client.request(ControlRequest::SearchContent {
            roots: wire_paths(roots),
            query: query.clone(),
            limits: *limits,
        })? {
            ReplyOk::ContentHits(found) => Ok(found),
            other => Err(wrong_shape("content search results", &other)),
        }
    }

    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        guard_off_ui();
        let got = self
            .client
            .request_full(ControlRequest::write_file(wire_path(p)), bytes)?;
        match got.reply {
            ReplyOk::Meta(meta) => Ok(meta),
            other => Err(wrong_shape("the written file's metadata", &other)),
        }
    }

    fn write_document(
        &self,
        p: &Path,
        bytes: &[u8],
        baseline: super::WriteBaseline,
    ) -> io::Result<super::DocumentWrite> {
        guard_off_ui();
        if !self.peer().has_feature(feature::DOCUMENT_WRITE) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "update lyrel-server to save with a document baseline",
            ));
        }
        match self
            .client
            .request_full(
                ControlRequest::write_document(wire_path(p), baseline),
                bytes,
            )?
            .reply
        {
            ReplyOk::Path(envelope) => serde_json::from_str(&envelope).map_err(io::Error::other),
            other => Err(wrong_shape("a document write result", &other)),
        }
    }

    fn open_write(&self, p: &Path) -> io::Result<Box<dyn HostWrite>> {
        guard_off_ui();
        if !self.peer().has_feature(feature::FILE_WRITE) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the lyrel-server on this host (build {}) cannot stream file writes; update lyrel-server",
                    self.peer().build
                ),
            ));
        }
        match self
            .client
            .request(ControlRequest::OpenWrite { path: wire_path(p) })?
        {
            ReplyOk::WriteOpened { session } => Ok(Box::new(ControlWrite {
                client: Arc::clone(&self.client),
                session,
                finished: false,
            })),
            other => Err(wrong_shape("an opened write session", &other)),
        }
    }

    fn copy_path(&self, from: &Path, to: &Path) -> io::Result<()> {
        guard_off_ui();
        if !self.peer().has_feature(feature::HOST_COPY) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the lyrel-server on this host (build {}) does not support server-side copy; update lyrel-server",
                    self.peer().build
                ),
            ));
        }
        self.expect_unit(ControlRequest::CopyPath {
            from: wire_path(from),
            to: wire_path(to),
        })
    }

    fn create_file_new(&self, p: &Path) -> io::Result<()> {
        guard_off_ui();
        self.expect_unit(ControlRequest::CreateFileNew { path: wire_path(p) })
    }

    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        guard_off_ui();
        self.expect_unit(ControlRequest::CreateDir {
            path: wire_path(p),
            recursive,
        })
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        guard_off_ui();
        self.expect_unit(ControlRequest::Rename {
            from: wire_path(from),
            to: wire_path(to),
        })
    }

    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        guard_off_ui();
        self.expect_unit(ControlRequest::Remove {
            path: wire_path(p),
            recursive,
        })
    }

    fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
        guard_off_ui();
        match self
            .client
            .request(ControlRequest::RepoRoot { path: wire_path(p) })?
        {
            ReplyOk::OptPath(path) => Ok(path.map(PathBuf::from)),
            other => Err(wrong_shape("a repository root", &other)),
        }
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
        guard_off_ui();
        match self.client.request(ControlRequest::Git {
            cwd: wire_path(cwd),
            args: args.iter().map(|a| (*a).to_string()).collect(),
        })? {
            ReplyOk::Output(out) => Ok(out),
            other => Err(wrong_shape("a process result", &other)),
        }
    }

    fn git_with_deadline(
        &self,
        cwd: &Path,
        args: &[&str],
        deadline: Duration,
    ) -> io::Result<Output> {
        guard_off_ui();
        let req = ControlRequest::Git {
            cwd: wire_path(cwd),
            args: args.iter().map(|a| (*a).to_string()).collect(),
        };
        match self.client.request_with_deadline(req, &[], deadline)?.reply {
            ReplyOk::Output(out) => Ok(out),
            other => Err(wrong_shape("a process result", &other)),
        }
    }

    fn shells(&self) -> io::Result<ShellInventory> {
        guard_off_ui();
        match self.client.request(ControlRequest::Shells)? {
            ReplyOk::Shells(inv) => Ok(inv),
            other => Err(wrong_shape("a shell inventory", &other)),
        }
    }

    fn agent_environment(&self) -> io::Result<BTreeMap<String, String>> {
        guard_off_ui();
        let mut environment = self.peer().agent_environment.clone().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "update lyrel-server: this peer does not report its agent environment",
            )
        })?;
        environment.retain(|key, _| is_agent_environment_key(key));
        Ok(environment)
    }

    fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
        guard_off_ui();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "control host adapter does not support file watching",
        ))
    }

    fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    fn supports_lsp_process(&self) -> bool {
        self.peer().has_feature(feature::LSP_PROCESS_V1)
    }

    fn resolve_executable(&self, program: &str) -> io::Result<Option<PathBuf>> {
        guard_off_ui();
        if !self.supports_lsp_process() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the lyrel-server on this host (build {}) cannot resolve executables; update lyrel-server",
                    self.peer().build
                ),
            ));
        }
        match self.client.request(ControlRequest::ResolveExecutable {
            program: program.to_string(),
        })? {
            ReplyOk::OptPath(path) => Ok(path.map(PathBuf::from)),
            other => Err(wrong_shape("a resolved executable path", &other)),
        }
    }
}

/// A bound read session over [`ControlClient`], one `ReadChunk` per segment.
struct ControlRead {
    client: Arc<ControlClient>,
    session: u64,
    meta: Meta,
    offset: u64,
    closed: bool,
}

impl HostRead for ControlRead {
    fn meta(&self) -> Meta {
        self.meta
    }

    fn read_segment(&mut self, max_bytes: u64) -> io::Result<Vec<u8>> {
        guard_off_ui();
        if max_bytes == 0 || max_bytes > crate::host::transfer::SEGMENT_BYTES_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "a read segment must be 1..={} bytes, not {max_bytes}",
                    crate::host::transfer::SEGMENT_BYTES_MAX
                ),
            ));
        }
        let remaining = self.meta.len.saturating_sub(self.offset);
        if remaining == 0 {
            return Ok(Vec::new());
        }
        let want = max_bytes.min(remaining);
        let got = self.client.request_full(
            ControlRequest::ReadChunk {
                session: self.session,
                max_bytes: want,
            },
            &[],
        )?;
        match got.reply {
            ReplyOk::FileMeta { meta } => {
                if meta != self.meta {
                    self.closed = true;
                    return Err(crate::host::read::file_changed(
                        "the peer answered a segment with a different file version",
                    ));
                }
                if got.blob.len() as u64 > want {
                    self.closed = true;
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "the peer returned {} bytes for a {want}-byte segment",
                            got.blob.len()
                        ),
                    ));
                }
                if got.blob.is_empty() {
                    self.closed = true;
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the peer ended a read session before its own version length",
                    ));
                }
                self.offset += got.blob.len() as u64;
                Ok(got.blob)
            }
            other => {
                self.closed = true;
                Err(wrong_shape("the next file segment", &other))
            }
        }
    }
}

impl Drop for ControlRead {
    fn drop(&mut self) {
        if !self.closed && self.client.is_connected() {
            let _ = self.client.post(ControlRequest::CloseRead {
                session: self.session,
            });
        }
    }
}

/// A staged streaming write session over [`ControlClient`], one `WriteChunk` per segment.
struct ControlWrite {
    client: Arc<ControlClient>,
    session: u64,
    finished: bool,
}

impl HostWrite for ControlWrite {
    fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
        guard_off_ui();
        if bytes.len() as u64 > crate::host::transfer::SEGMENT_BYTES_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "a write segment must be at most {} bytes, not {}",
                    crate::host::transfer::SEGMENT_BYTES_MAX,
                    bytes.len()
                ),
            ));
        }
        if self.finished {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "write session is already finished",
            ));
        }
        match self.client.request_full(
            ControlRequest::WriteChunk {
                session: self.session,
            },
            bytes,
        ) {
            Ok(got) => match got.reply {
                ReplyOk::Unit => Ok(()),
                other => {
                    self.finished = true;
                    Err(wrong_shape("a write chunk acknowledgement", &other))
                }
            },
            Err(e) => {
                self.finished = true;
                Err(e)
            }
        }
    }

    fn commit(mut self: Box<Self>) -> io::Result<Meta> {
        guard_off_ui();
        self.finished = true;
        match self.client.request(ControlRequest::CommitWrite {
            session: self.session,
        })? {
            ReplyOk::Meta(meta) => Ok(meta),
            other => Err(wrong_shape("the committed file's metadata", &other)),
        }
    }

    fn cancel(mut self: Box<Self>) {
        if !self.finished {
            self.finished = true;
            if self.client.is_connected() {
                let _ = self.client.request(ControlRequest::CancelWrite {
                    session: self.session,
                });
            }
        }
    }
}

impl Drop for ControlWrite {
    fn drop(&mut self) {
        if !self.finished && self.client.is_connected() {
            let _ = self.client.post(ControlRequest::CancelWrite {
                session: self.session,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;
    use crate::client::stream_pair;
    use crate::core::shells::DetectedShell;
    use crate::daemon::control::{
        CONTROL_VERSION, ControlClientMsg, ControlHello, ControlReply, ControlServerMsg,
    };
    use crate::daemon::protocol::PROTOCOL_VERSION;
    use crate::host::MTime;

    fn sample_meta() -> Meta {
        Meta {
            is_dir: false,
            is_symlink: false,
            len: 5,
            mtime: Some(MTime {
                secs: 1_769_000_000,
                nanos: 0,
            }),
            readonly: false,
        }
    }

    fn hello_ok(
        separator: char,
        home: &str,
        agent_environment: Option<BTreeMap<String, String>>,
        features: Vec<String>,
    ) -> ControlHelloOk {
        ControlHelloOk {
            control_version: CONTROL_VERSION,
            protocol_version: PROTOCOL_VERSION,
            build: "test-remote".into(),
            separator,
            home: home.into(),
            os: None,
            agent_environment,
            features,
            instance: "remote-instance".into(),
            started_at: None,
        }
    }

    fn handshake(r: &mut impl Read, w: &mut impl Write, ok: ControlHelloOk) {
        assert!(matches!(
            ControlClientMsg::read(r).expect("read hello"),
            ControlClientMsg::Hello(_)
        ));
        ControlServerMsg::HelloOk(ok)
            .encode(w)
            .expect("send hello ok");
    }

    #[test]
    fn control_host_delegates_git_files_stat_shells_and_agent_env() {
        let (client_end, server_end) = stream_pair();
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), "/home/dev".into());
        env.insert("LYREL_HOST_OS".into(), "linux".into());
        env.insert("UNRELATED_SECRET".into(), "must-be-filtered".into());
        let ok = hello_ok('/', "/home/dev", Some(env), vec![feature::CONTROL.into()]);

        let server = std::thread::spawn(move || {
            let mut r = server_end.try_clone().expect("clone");
            let mut w = server_end;
            handshake(&mut r, &mut w, ok);

            loop {
                let Ok(msg) = ControlClientMsg::read(&mut r) else {
                    break;
                };
                match msg {
                    ControlClientMsg::Request { req_id, req } => match req {
                        ControlRequest::Stat { path } => {
                            assert_eq!(path, "/home/dev/repo");
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::Meta(sample_meta())),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::Exists { path } => {
                            assert_eq!(path, "/home/dev/repo/.git");
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::Bool(true)),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::ReadFile { path, max_bytes } => {
                            assert_eq!(path, "/home/dev/.pi/agent/extensions/lyrel/index.ts");
                            assert_eq!(max_bytes, 1024);
                            ControlServerMsg::ResponseBlob {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::FileMeta {
                                    meta: sample_meta(),
                                }),
                                blob: b"hello".to_vec(),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::Git { cwd, args } => {
                            assert_eq!(cwd, "/home/dev/repo");
                            assert_eq!(args, vec!["rev-parse", "--show-toplevel"]);
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::Output(Output {
                                    status: Some(0),
                                    stdout: b"/home/dev/repo\n".to_vec(),
                                    stderr: Vec::new(),
                                })),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::Shells => {
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::Shells(ShellInventory {
                                    default_name: "bash".into(),
                                    shells: vec![DetectedShell {
                                        label: "bash".into(),
                                        program: "/bin/bash".into(),
                                        args: Vec::new(),
                                        args_are_lyrel_defaults: true,
                                        user_authored: false,
                                    }],
                                })),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        other => panic!("unexpected request: {other:?}"),
                    },
                    ControlClientMsg::RequestBlob {
                        req_id,
                        req:
                            ControlRequest::WriteFile(
                                crate::daemon::control::FileWriteTarget::Unconditional { path },
                            ),
                        blob,
                    } => {
                        assert_eq!(path, "/home/dev/out.txt");
                        assert_eq!(blob, b"bytes");
                        ControlServerMsg::Response {
                            req_id,
                            reply: ControlReply::Ok(ReplyOk::Meta(sample_meta())),
                        }
                        .encode(&mut w)
                        .unwrap();
                    }
                    other => panic!("unexpected client msg: {other:?}"),
                }
            }
        });

        let client = Arc::new(
            ControlClient::over_stream(
                client_end,
                &ControlHello::host_rpc("unit-token", "unit-host"),
            )
            .expect("handshake"),
        );
        let id = HostId::from_connection_key("ssh-direct:dev@box:22");
        let host = ControlHost::new(id, Arc::clone(&client));

        assert_eq!(host.id(), id);
        assert!(!host.id().is_local());
        assert_eq!(host.separator(), '/');
        assert_eq!(host.home(), PathBuf::from("/home/dev"));
        assert!(host.is_absolute(Path::new("/home/dev/repo")));
        assert!(!host.is_absolute(Path::new("relative/repo")));
        assert!(host.is_connected());

        assert_eq!(
            host.stat(Path::new("/home/dev/repo")).unwrap(),
            sample_meta()
        );
        assert!(host.exists(Path::new("/home/dev/repo/.git")));
        assert_eq!(
            host.read_file(
                Path::new("/home/dev/.pi/agent/extensions/lyrel/index.ts"),
                1024
            )
            .unwrap(),
            b"hello"
        );
        assert_eq!(
            host.write_file(Path::new("/home/dev/out.txt"), b"bytes")
                .unwrap(),
            sample_meta()
        );
        let out = host
            .git(
                Path::new("/home/dev/repo"),
                &["rev-parse", "--show-toplevel"],
            )
            .unwrap();
        assert!(out.success());
        assert_eq!(out.stdout_trimmed(), "/home/dev/repo");

        let shells = host.shells().unwrap();
        assert_eq!(shells.default_name, "bash");
        assert_eq!(shells.shells[0].program, "/bin/bash");

        let env = host.agent_environment().unwrap();
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/dev"));
        assert_eq!(env.get("LYREL_HOST_OS").map(String::as_str), Some("linux"));
        assert!(
            !env.contains_key("UNRELATED_SECRET"),
            "non-allowlisted keys must be filtered"
        );

        client.close();
        server.join().expect("server thread");
    }

    #[test]
    fn control_host_fails_closed_when_peer_lacks_optional_capabilities() {
        let (client_end, server_end) = stream_pair();
        let ok = hello_ok('\\', r"C:\Users\dev", None, vec![feature::CONTROL.into()]);
        let server = std::thread::spawn(move || {
            let mut r = server_end.try_clone().expect("clone");
            let mut w = server_end;
            handshake(&mut r, &mut w, ok);
        });

        let client = Arc::new(
            ControlClient::over_stream(
                client_end,
                &ControlHello::host_rpc("unit-token", "unit-host"),
            )
            .expect("handshake"),
        );
        let host = ControlHost::new(HostId::from_connection_key("ssh:win"), Arc::clone(&client));

        assert_eq!(host.separator(), '\\');
        assert!(host.is_absolute(Path::new(r"C:\Users\dev")));
        assert!(host.is_absolute(Path::new(r"\\server\share")));
        assert!(!host.is_absolute(Path::new("relative")));
        assert_eq!(
            host.agent_environment().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.read_link(Path::new(r"C:\link")).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.search_content(&[], &ContentQuery::default(), &ContentLimits::default())
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.resolve_executable("git").unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.watch(&[]).err().expect("watch must fail").kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.open_read(Path::new(r"C:\file"))
                .err()
                .expect("open_read must fail without FILE_RANGE")
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.open_read_validated(Path::new(r"C:\file"), None)
                .err()
                .expect("open_read_validated must fail without BULK_TRANSFER")
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.open_write(Path::new(r"C:\file"))
                .err()
                .expect("open_write must fail without FILE_WRITE")
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            host.copy_path(Path::new(r"C:\a"), Path::new(r"C:\b"))
                .err()
                .expect("copy_path must fail without HOST_COPY")
                .kind(),
            io::ErrorKind::Unsupported
        );

        client.close();
        server.join().expect("server thread");
    }

    #[test]
    fn control_host_streams_reads_validated_reads_writes_and_copy_path() {
        let (client_end, server_end) = stream_pair();
        let ok = hello_ok(
            '/',
            "/home/dev",
            None,
            vec![
                feature::CONTROL.into(),
                feature::FILE_RANGE.into(),
                feature::FILE_WRITE.into(),
                feature::BULK_TRANSFER.into(),
                feature::HOST_COPY.into(),
            ],
        );
        let etag = crate::host::transfer::strong_etag(b"hello");
        let etag_for_server = etag.clone();
        let server = std::thread::spawn(move || {
            let mut r = server_end.try_clone().expect("clone");
            let mut w = server_end;
            handshake(&mut r, &mut w, ok);

            let mut staged = Vec::new();
            loop {
                let Ok(msg) = ControlClientMsg::read(&mut r) else {
                    break;
                };
                match msg {
                    ControlClientMsg::Request { req_id, req } => match req {
                        ControlRequest::OpenRead { path } => {
                            assert_eq!(path, "/home/dev/in.txt");
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::ReadOpened {
                                    session: 11,
                                    meta: sample_meta(),
                                }),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::ReadChunk { session, max_bytes } => {
                            assert_eq!(session, 11);
                            assert!(max_bytes >= 5);
                            ControlServerMsg::ResponseBlob {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::FileMeta {
                                    meta: sample_meta(),
                                }),
                                blob: b"hello".to_vec(),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::CloseRead { session } => {
                            assert_eq!(session, 11);
                        }
                        ControlRequest::OpenReadValidated {
                            path,
                            if_none_match,
                        } => {
                            assert_eq!(path, "/home/dev/in.txt");
                            assert_eq!(if_none_match.as_deref(), Some(etag_for_server.as_str()));
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::ReadNotModified {
                                    meta: sample_meta(),
                                    etag: etag_for_server.clone(),
                                }),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::OpenWrite { path } => {
                            assert_eq!(path, "/home/dev/out.txt");
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::WriteOpened { session: 22 }),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::CommitWrite { session } => {
                            assert_eq!(session, 22);
                            assert_eq!(staged, b"world");
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::Meta(sample_meta())),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        ControlRequest::CopyPath { from, to } => {
                            assert_eq!(from, "/home/dev/a");
                            assert_eq!(to, "/home/dev/b");
                            ControlServerMsg::Response {
                                req_id,
                                reply: ControlReply::Ok(ReplyOk::Unit),
                            }
                            .encode(&mut w)
                            .unwrap();
                        }
                        other => panic!("unexpected request: {other:?}"),
                    },
                    ControlClientMsg::RequestBlob {
                        req_id,
                        req: ControlRequest::WriteChunk { session },
                        blob,
                    } => {
                        assert_eq!(session, 22);
                        staged.extend_from_slice(&blob);
                        ControlServerMsg::Response {
                            req_id,
                            reply: ControlReply::Ok(ReplyOk::Unit),
                        }
                        .encode(&mut w)
                        .unwrap();
                    }
                    other => panic!("unexpected client msg: {other:?}"),
                }
            }
        });

        let client = Arc::new(
            ControlClient::over_stream(
                client_end,
                &ControlHello::host_rpc("unit-token", "unit-host"),
            )
            .expect("handshake"),
        );
        let host = ControlHost::new(HostId::from_connection_key("ssh:dev"), Arc::clone(&client));

        let mut reader = host.open_read(Path::new("/home/dev/in.txt")).unwrap();
        assert_eq!(reader.read_segment(64).unwrap(), b"hello");
        assert!(reader.read_segment(64).unwrap().is_empty());
        drop(reader);

        match host
            .open_read_validated(Path::new("/home/dev/in.txt"), Some(&etag))
            .unwrap()
        {
            ValidatedRead::NotModified { etag: got, .. } => assert_eq!(got, etag),
            ValidatedRead::Modified { .. } => panic!("expected NotModified"),
        }

        let mut writer = host.open_write(Path::new("/home/dev/out.txt")).unwrap();
        writer.write_segment(b"wo").unwrap();
        writer.write_segment(b"rld").unwrap();
        assert_eq!(writer.commit().unwrap(), sample_meta());

        host.copy_path(Path::new("/home/dev/a"), Path::new("/home/dev/b"))
            .unwrap();

        client.close();
        server.join().expect("server thread");
    }
}
