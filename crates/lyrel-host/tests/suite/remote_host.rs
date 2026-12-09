//! Real-process integration tests for [`RemoteHost`] against a live
//! `lyrel-runtime` process over Next v4 multiplexed `CONTROL` + 16 KiB `BULK`
//! streaming.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_host::sqlite::{SqliteCancel, SqliteCellRead, SqliteQuery, SqliteValue};
use lyrel_host::{
    ContentLimits, ContentQuery, DocumentVersion, DocumentWrite, Host, HostId, RemoteHost,
    WriteBaseline,
};
use lyrel_transport::PUSH_ENDPOINT;

fn sibling_bin(name: &str) -> PathBuf {
    let bin_name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1) {
            let candidate = ancestor.join(&bin_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    for profile in ["debug", "release"] {
        if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
            let candidate = Path::new(&target_dir).join(profile).join(&bin_name);
            if candidate.is_file() {
                return candidate;
            }
        }
        let candidate = workspace_root.join("target").join(profile).join(&bin_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("expected {name} binary (build with `-p lyrel-runtime -p lyrel-holder` first)");
}

struct LiveRuntime {
    child: Child,
    state_dir: PathBuf,
    _temp: tempfile::TempDir,
}

impl LiveRuntime {
    fn spawn() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let state_dir = temp.path().join("state");
        let runtime_bin = sibling_bin("lyrel-runtime");
        let holder_bin = sibling_bin("lyrel-holder");
        let mut child = Command::new(&runtime_bin)
            .arg(&state_dir)
            .arg(&holder_bin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn lyrel-runtime");

        let endpoint_file = state_dir.join(PUSH_ENDPOINT);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !endpoint_file.is_file() {
            if let Some(status) = child.try_wait().expect("try_wait") {
                let mut err = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut stderr, &mut err);
                }
                panic!("lyrel-runtime exited prematurely with {status}: {err}");
            }
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish {PUSH_ENDPOINT} in time"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        Self {
            child,
            state_dir,
            _temp: temp,
        }
    }

    fn state_dir(&self) -> &Path {
        &self.state_dir
    }
}

impl Drop for LiveRuntime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn remote_host_file_read_write_bulk_and_conditional_save() {
    let rt = LiveRuntime::spawn();
    let work = tempfile::tempdir().unwrap();
    let host = RemoteHost::connect_runtime(HostId::from_connection_key("test-rt"), rt.state_dir())
        .expect("connect RemoteHost");

    // 1. Small write_file + read_file + stat + read_dir
    let file = work.path().join("hello.txt");
    let meta = host.write_file(&file, b"hello next").expect("write_file");
    assert_eq!(meta.len, 10);
    assert_eq!(host.read_file(&file, 1024).unwrap(), b"hello next");
    assert_eq!(host.stat(&file).unwrap().len, 10);
    let entries = host.read_dir(work.path(), None).unwrap();
    assert!(entries.iter().any(|e| e.name == "hello.txt" && !e.is_dir));

    // 2. Large (> 80 KiB) file streamed across multiple 16 KiB BULK fragments
    let large_path = work.path().join("large.bin");
    let large_payload: Vec<u8> = (0..(96 * 1024)).map(|i| (i % 251) as u8).collect();
    host.write_file(&large_path, &large_payload)
        .expect("write_file large over BULK");
    let round_trip = host
        .read_file(&large_path, 1024 * 1024)
        .expect("read_file large over BULK");
    assert_eq!(round_trip, large_payload);

    // 3. Conditional save (write_document): Missing -> Saved -> Version -> Saved -> Conflict -> Overwrite
    let doc = work.path().join("doc.md");
    let v1_bytes = b"version one\n";
    let saved1 = host
        .write_document(&doc, v1_bytes, WriteBaseline::Missing)
        .expect("write_document Missing");
    let v1 = match saved1 {
        DocumentWrite::Saved { version, .. } => {
            assert_eq!(version, DocumentVersion::of_bytes(v1_bytes));
            version
        }
        other => panic!("expected Saved, got {other:?}"),
    };

    // Missing baseline now conflicts
    let conflict_missing = host
        .write_document(&doc, b"nope", WriteBaseline::Missing)
        .expect("write_document Missing conflict");
    assert!(matches!(conflict_missing, DocumentWrite::Conflict { .. }));

    // Matching version baseline succeeds
    let v2_bytes = b"version two\n";
    let saved2 = host
        .write_document(&doc, v2_bytes, WriteBaseline::Version(v1))
        .expect("write_document Version");
    assert!(matches!(saved2, DocumentWrite::Saved { .. }));
    assert_eq!(host.read_file(&doc, 1024).unwrap(), v2_bytes);

    // Stale v1 baseline conflicts
    let stale = host
        .write_document(&doc, b"stale write", WriteBaseline::Version(v1))
        .expect("write_document stale conflict");
    assert!(matches!(stale, DocumentWrite::Conflict { .. }));
    assert_eq!(host.read_file(&doc, 1024).unwrap(), v2_bytes);

    // Explicit Overwrite succeeds
    let v3_bytes = b"version three\n";
    let overwritten = host
        .write_document(&doc, v3_bytes, WriteBaseline::Overwrite)
        .expect("write_document Overwrite");
    assert!(matches!(overwritten, DocumentWrite::Saved { .. }));
    assert_eq!(host.read_file(&doc, 1024).unwrap(), v3_bytes);
}

#[test]
fn remote_host_content_search() {
    let rt = LiveRuntime::spawn();
    let work = tempfile::tempdir().unwrap();
    let host =
        RemoteHost::connect_runtime(HostId::from_connection_key("test-search"), rt.state_dir())
            .expect("connect RemoteHost");

    host.create_dir(&work.path().join("src"), false).unwrap();
    host.write_file(
        &work.path().join("src").join("alpha.rs"),
        b"fn main() {\n    println!(\"needle_token_42\");\n}\n",
    )
    .unwrap();
    host.write_file(
        &work.path().join("src").join("beta.rs"),
        b"fn helper() -> i32 { 7 }\n",
    )
    .unwrap();

    let query = ContentQuery {
        pattern: "needle_token_42".into(),
        ..ContentQuery::default()
    };
    let results = host
        .search_content(
            &[work.path().to_path_buf()],
            &query,
            &ContentLimits::default(),
        )
        .expect("search_content");
    assert_eq!(results.hits.len(), 1);
    assert!(results.hits[0].path.ends_with("alpha.rs"));
    assert_eq!(results.hits[0].line, 2);
}

#[test]
fn remote_host_sqlite_inspection() {
    let rt = LiveRuntime::spawn();
    let work = tempfile::tempdir().unwrap();
    let db_path = work.path().join("inspect.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY, label TEXT);\
             INSERT INTO items VALUES (1, 'alpha'), (2, 'beta'), (3, 'gamma');",
        )
        .unwrap();
    }

    let host =
        RemoteHost::connect_runtime(HostId::from_connection_key("test-sqlite"), rt.state_dir())
            .expect("connect RemoteHost");

    let cancel = SqliteCancel::default();
    let opened = host.sqlite_open(&db_path, &cancel).expect("sqlite_open");
    assert_eq!(opened.objects.len(), 1);
    assert_eq!(opened.objects[0].name, "items");

    let cols = host
        .sqlite_columns(opened.view, "items", &cancel)
        .expect("sqlite_columns");
    assert_eq!(cols.names, vec!["id", "label"]);

    let query = SqliteQuery {
        table: "items".into(),
        columns: cols.names,
        order: cols.order,
        ..SqliteQuery::default()
    };
    let count = host
        .sqlite_count(opened.view, &query, &cancel)
        .expect("sqlite_count");
    assert_eq!(count, 3);

    let page = host
        .sqlite_page(opened.view, &query, &cancel)
        .expect("sqlite_page");
    assert_eq!(page.rows.len(), 3);

    let cell = host
        .sqlite_value(
            opened.view,
            &query,
            SqliteCellRead {
                row: 1,
                column: 1,
                offset: 0,
                max_bytes: 1024,
            },
            &cancel,
        )
        .expect("sqlite_value");
    match cell {
        SqliteValue::Text { preview, .. } => assert_eq!(preview, b"beta"),
        other => panic!("expected Text('beta'), got {other:?}"),
    }

    host.sqlite_close(opened.view);
}

#[test]
fn remote_host_git_scope_hardening_enforces_readonly_mutate_and_inject_pty() {
    let rt = LiveRuntime::spawn();
    let work = tempfile::tempdir().unwrap();
    let repo = work.path();

    // Initialize a real git repository using a full-scope connection.
    let full_host =
        RemoteHost::connect_runtime(HostId::from_connection_key("git-setup"), rt.state_dir())
            .expect("connect full RemoteHost");
    assert!(full_host.git(repo, &["init"]).unwrap().success());
    assert!(
        full_host
            .git(repo, &["config", "user.email", "test@lyrel.dev"])
            .unwrap()
            .success()
    );
    assert!(
        full_host
            .git(repo, &["config", "user.name", "Lyrel Test"])
            .unwrap()
            .success()
    );
    full_host
        .write_file(&repo.join("README.md"), b"hello git\n")
        .unwrap();
    assert!(full_host.git(repo, &["add", "."]).unwrap().success());
    assert!(
        full_host
            .git(repo, &["commit", "-m", "initial"])
            .unwrap()
            .success()
    );

    // 1. ReadStatus-only connection: allowlisted read-only subcommands succeed;
    //    mutating subcommands and command-executing flags are denied.
    let mut ro_client = lyrel_client::PushClient::connect(rt.state_dir()).expect("connect ro");
    ro_client
        .restrict_scopes(&[lyrel_wire::methods::PermissionScope::ReadStatus])
        .expect("restrict to ReadStatus");
    let ro_host = RemoteHost::from_push_client(HostId::from_connection_key("git-ro"), ro_client)
        .expect("ro RemoteHost");

    for args in [
        &["status", "--porcelain"][..],
        &["rev-parse", "--show-toplevel"][..],
        &["log", "-n", "1", "--oneline"][..],
        &["diff"][..],
        &["worktree", "list", "--porcelain"][..],
        &["branch", "--list"][..],
    ] {
        let out = ro_host
            .git(repo, args)
            .unwrap_or_else(|e| panic!("expected ReadStatus git {args:?} to succeed: {e}"));
        assert!(
            out.success(),
            "git {args:?} failed: {}",
            out.stderr_trimmed()
        );
    }

    for args in [
        &["add", "."][..],
        &["commit", "-m", "nope"][..],
        &["checkout", "-b", "nope"][..],
        &["reset"][..],
        &["stash"][..],
        &["clean", "-n"][..],
        &["worktree", "add", "wt-nope"][..],
        &["branch", "nope-branch"][..],
    ] {
        let err = ro_host
            .git(repo, args)
            .expect_err(&format!("expected ReadStatus git {args:?} to be denied"));
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::PermissionDenied,
            "expected PermissionDenied for ReadStatus git {args:?}, got {err:?}"
        );
    }

    // 2. ReadStatus + MutateWorkspace connection (no InjectPty):
    //    mutating subcommands succeed, but command-executing flags are still denied.
    let mut rw_client = lyrel_client::PushClient::connect(rt.state_dir()).expect("connect rw");
    rw_client
        .restrict_scopes(&[
            lyrel_wire::methods::PermissionScope::ReadStatus,
            lyrel_wire::methods::PermissionScope::MutateWorkspace,
        ])
        .expect("restrict to ReadStatus + MutateWorkspace");
    let rw_host = RemoteHost::from_push_client(HostId::from_connection_key("git-rw"), rw_client)
        .expect("rw RemoteHost");

    assert!(
        rw_host
            .git(repo, &["branch", "allowed-branch"])
            .expect("MutateWorkspace branch creation")
            .success()
    );

    for args in [
        &["-c", "core.pager=cat", "status"][..],
        &["--config-env=core.pager=PAGER", "status"][..],
        &["--exec-path=/tmp", "status"][..],
        &["ls-remote", "--upload-pack=echo", "."][..],
        &["push", "--receive-pack=echo", "."][..],
    ] {
        let err = rw_host
            .git(repo, args)
            .expect_err(&format!("expected non-InjectPty git {args:?} to be denied"));
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::PermissionDenied,
            "expected PermissionDenied for non-InjectPty git {args:?}, got {err:?}"
        );
    }
}

#[test]
fn remote_host_open_write_and_open_read_stream_over_bulk() {
    let rt = LiveRuntime::spawn();
    let work = tempfile::tempdir().unwrap();
    let host =
        RemoteHost::connect_runtime(HostId::from_connection_key("test-stream"), rt.state_dir())
            .expect("connect RemoteHost");

    let target = work.path().join("streamed.bin");
    let payload: Vec<u8> = (0..(48 * 1024)).map(|i| (i % 199) as u8).collect();
    let mut writer = host.open_write(&target).expect("open_write");
    for chunk in payload.chunks(8192) {
        writer.write_segment(chunk).expect("write_segment");
    }
    let meta = writer.commit().expect("commit");
    assert_eq!(meta.len, payload.len() as u64);

    let mut reader = host.open_read(&target).expect("open_read");
    let mut got = Vec::new();
    loop {
        let chunk = reader.read_segment(16 * 1024).expect("read_segment");
        if chunk.is_empty() {
            break;
        }
        got.extend_from_slice(&chunk);
    }
    assert_eq!(got, payload);
}

#[test]
fn remote_host_bulk_save_permission_denial_does_not_wedge_client() {
    let rt = LiveRuntime::spawn();
    let work = tempfile::tempdir().unwrap();
    let seed_file = work.path().join("seed.txt");
    let full_host =
        RemoteHost::connect_runtime(HostId::from_connection_key("save-setup"), rt.state_dir())
            .expect("connect full RemoteHost");
    full_host
        .write_file(&seed_file, b"seed content")
        .expect("seed write_file");

    let mut ro_client = lyrel_client::PushClient::connect(rt.state_dir()).expect("connect ro");
    ro_client
        .restrict_scopes(&[lyrel_wire::methods::PermissionScope::ReadStatus])
        .expect("restrict to ReadStatus");
    let ro_host = RemoteHost::from_push_client(HostId::from_connection_key("save-ro"), ro_client)
        .expect("ro RemoteHost");

    // 1. write_file on ReadStatus-only connection returns PermissionDenied.
    let err = ro_host
        .write_file(&seed_file, b"blocked overwrite")
        .expect_err("expected write_file to be denied");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::PermissionDenied,
        "expected PermissionDenied for write_file, got {err:?}"
    );

    // 2. Subsequent read operations still succeed (connection not wedged).
    assert_eq!(
        ro_host
            .read_file(&seed_file, 1024)
            .expect("read_file after denial"),
        b"seed content"
    );
    assert_eq!(ro_host.stat(&seed_file).expect("stat after denial").len, 12);

    // 3. Subsequent write_document also cleanly returns PermissionDenied (not "another save is active").
    let err2 = ro_host
        .write_document(&seed_file, b"blocked doc", WriteBaseline::Overwrite)
        .expect_err("expected write_document to be denied");
    assert_eq!(
        err2.kind(),
        std::io::ErrorKind::PermissionDenied,
        "expected PermissionDenied for second write_document, got {err2:?}"
    );
    assert!(
        !err2.to_string().contains("another save is active"),
        "upload state was wedged: {err2}"
    );
}
