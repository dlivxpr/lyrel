//! Behavioral tests for `DaemonStateGuard`, `directory_suggestions`, and binary `file-transfer`.

use std::fs;
use std::path::Path;

use bytes::Bytes;
use lyrel_daemon::directory_suggestions::{
    CAN_VALIDATE_DIRECTORY_CACHE_FROM_METADATA, DEFAULT_LIMIT, DEFAULT_MAX_DEPTH,
    DEFAULT_MAX_ENTRIES_SCANNED, DEFAULT_SEARCH_DEADLINE_MS, MAX_LIMIT,
    SearchDirectoryEntriesOptions, SuggestionKind, search_directory_entries,
};
use lyrel_daemon::file_guard::{DaemonStateGuard, validate_safe_file_name};
use lyrel_daemon::file_transfer::{
    FileTransferSession, FileTransferStore, MAX_SMALL_FILE_UPLOAD_BYTES,
};
use lyrel_protocol::binary::file_transfer::{FileBeginMetadata, FileEncoding, FileTransferFrame};
use tempfile::TempDir;

#[test]
fn file_guard_hard_rejects_lyrel_home_secrets_keypair_prefixes_and_traversal() {
    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();

    // Create real secret files in $LYREL_HOME.
    fs::write(home.path().join("daemon-keypair.json"), "{}").unwrap();
    fs::write(home.path().join("client-keypair.json"), "{}").unwrap();
    fs::write(home.path().join("client-keypair.json.bak"), "{}").unwrap();
    fs::write(home.path().join(".client-keypair.json.123.tmp"), "{}").unwrap();
    fs::write(home.path().join("local-credential"), "secret").unwrap();
    fs::create_dir_all(home.path().join("terminal-worker")).unwrap();
    fs::write(home.path().join("terminal-worker").join("tok"), "s").unwrap();
    fs::create_dir_all(home.path().join("uploads")).unwrap();
    fs::write(home.path().join("uploads").join("ok.txt"), "hi").unwrap();
    fs::write(home.path().join("hosts.json"), "[]").unwrap();
    fs::write(home.path().join(".hosts-abc.tmp"), "[]").unwrap();

    let guard = DaemonStateGuard::new(home.path().to_path_buf());

    // Even owners MUST be blocked from blanket-banned secret paths.
    for rel in [
        "daemon-keypair.json",
        "client-keypair.json",
        "client-keypair.json.bak",
        ".client-keypair.json.123.tmp",
        "local-credential",
        "terminal-worker/tok",
        "hosts.json",
        ".hosts-abc.tmp",
    ] {
        assert!(
            guard.is_refused(home.path(), Some(rel), true),
            "expected secret path '{rel}' to be refused even for owner"
        );
    }

    // Non-owner cannot read arbitrary daemon state files, but CAN read user-content dirs.
    assert!(guard.is_refused(home.path(), Some("config.json"), false));
    assert!(!guard.is_refused(home.path(), Some("config.json"), true));
    assert!(!guard.is_refused(home.path(), Some("uploads/ok.txt"), false));

    // client-keypair.json* prefix is hard-rejected even outside $LYREL_HOME,
    // including non-dot suffixes (-bak, _tmp, ~).
    for suffix in [".copy", "-bak", "_tmp", "~"] {
        let name = format!("client-keypair.json{suffix}");
        fs::write(workspace.path().join(&name), "{}").unwrap();
        assert!(
            guard.is_refused(workspace.path(), Some(&name), true),
            "expected '{name}' to be refused"
        );
        assert!(
            guard.is_refused(home.path(), Some(&name), true),
            "expected '$LYREL_HOME/{name}' to be refused"
        );
    }

    // Traversal, backslashes, NUL bytes refused.
    assert!(guard.is_refused(workspace.path(), Some("../escape"), true));
    assert!(guard.is_refused(workspace.path(), Some("sub\\file"), true));
    assert!(guard.is_refused(workspace.path(), Some("bad\0name"), true));

    // Safe filenames accepted, dangerous filenames rejected.
    assert!(validate_safe_file_name("report.txt").is_ok());
    assert!(validate_safe_file_name("..").is_err());
    assert!(validate_safe_file_name("a/b.txt").is_err());
    assert!(validate_safe_file_name("a\\b.txt").is_err());
    assert!(validate_safe_file_name("a\0b.txt").is_err());
    assert!(validate_safe_file_name("client-keypair.json").is_err());
    assert!(validate_safe_file_name("client-keypair.json.tmp").is_err());
    assert!(validate_safe_file_name(".client-keypair.json.123").is_err());
}

#[cfg(unix)]
#[test]
fn file_guard_blocks_symlink_escape_into_lyrel_home_secret() {
    use std::os::unix::fs::symlink;

    let home = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let secret = home.path().join("daemon-keypair.json");
    fs::write(&secret, "secret").unwrap();
    let link = workspace.path().join("innocent.txt");
    symlink(&secret, &link).unwrap();

    let guard = DaemonStateGuard::new(home.path().to_path_buf());
    assert!(guard.is_refused(workspace.path(), Some("innocent.txt"), true));
}

#[cfg(windows)]
#[test]
fn windows_disables_parent_directory_mtime_cache_validation() {
    const { assert!(!CAN_VALIDATE_DIRECTORY_CACHE_FROM_METADATA) };
}

#[cfg(not(windows))]
#[test]
fn posix_enables_parent_directory_mtime_cache_validation() {
    const { assert!(CAN_VALIDATE_DIRECTORY_CACHE_FROM_METADATA) };
}

#[test]
fn directory_suggestions_separates_discovery_filtering_from_exact_retrieval() {
    assert_eq!(DEFAULT_LIMIT, 30);
    assert_eq!(MAX_LIMIT, 100);
    assert_eq!(DEFAULT_MAX_DEPTH, 12);
    assert_eq!(DEFAULT_MAX_ENTRIES_SCANNED, 20_000);
    assert_eq!(DEFAULT_SEARCH_DEADLINE_MS, 5_000);

    let root = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let make = |rel: &str| {
        let p = root.path().join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, "data").unwrap();
    };

    make("src/main.rs");
    make(".github/workflows/ci.yml");
    make(".vscode/settings.json");
    make(".claude/commands/run.md");
    make(".lyrel/config.json");
    make(".secret_hidden/token.txt");
    make("node_modules/pkg/index.js");
    make("target/debug/app");
    make("dist/bundle.js");
    make(".git/config");
    make("ignored_dir/notes.txt");
    make(".gitignore");
    fs::write(root.path().join(".gitignore"), "ignored_dir/\n").unwrap();

    let guard = DaemonStateGuard::new(home.path().to_path_buf());

    // Discovery: blank query / search skips build outputs, .git, gitignored, and non-whitelisted
    // hidden dirs, while keeping whitelisted dot directories.
    let discovered = search_directory_entries(
        &SearchDirectoryEntriesOptions {
            root: root.path().to_path_buf(),
            query: String::new(),
            respect_git_ignore: true,
            include_files: true,
            include_directories: true,
            limit: Some(100),
            ..SearchDirectoryEntriesOptions::default()
        },
        &guard,
    );
    let paths: Vec<&str> = discovered.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"src/main.rs"), "paths={paths:?}");
    assert!(
        paths.contains(&".github/workflows/ci.yml"),
        "paths={paths:?}"
    );
    assert!(paths.contains(&".vscode/settings.json"), "paths={paths:?}");
    assert!(
        paths.contains(&".claude/commands/run.md"),
        "paths={paths:?}"
    );
    assert!(paths.contains(&".lyrel/config.json"), "paths={paths:?}");
    assert!(
        !paths.iter().any(|p| p.contains("node_modules")),
        "paths={paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.starts_with("target")),
        "paths={paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.starts_with("dist")),
        "paths={paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.starts_with(".git/")),
        "paths={paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.contains(".secret_hidden")),
        "paths={paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.contains("ignored_dir")),
        "paths={paths:?}"
    );

    // Retrieval: naming an exact path inside root succeeds EVEN IF ignored or hidden.
    let exact = search_directory_entries(
        &SearchDirectoryEntriesOptions {
            root: root.path().to_path_buf(),
            query: "ignored_dir/notes.txt".to_owned(),
            respect_git_ignore: true,
            ..SearchDirectoryEntriesOptions::default()
        },
        &guard,
    );
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].path, "ignored_dir/notes.txt");
    assert_eq!(exact[0].kind, SuggestionKind::File);

    // Traversal outside root MUST return empty.
    let escaped = search_directory_entries(
        &SearchDirectoryEntriesOptions {
            root: root.path().to_path_buf(),
            query: "../outside.txt".to_owned(),
            ..SearchDirectoryEntriesOptions::default()
        },
        &guard,
    );
    assert!(escaped.is_empty());

    // Exact retrieval of client-keypair.json* MUST still be refused.
    make("client-keypair.json");
    let keypair = search_directory_entries(
        &SearchDirectoryEntriesOptions {
            root: root.path().to_path_buf(),
            query: "client-keypair.json".to_owned(),
            ..SearchDirectoryEntriesOptions::default()
        },
        &guard,
    );
    assert!(keypair.is_empty());
}

#[test]
fn file_transfer_uploads_valid_small_file_and_rejects_secrets_and_mismatch() {
    let home = TempDir::new().unwrap();
    let guard = DaemonStateGuard::new(home.path().to_path_buf());
    let store = FileTransferStore::new(home.path().to_path_buf(), guard);
    let mut session = FileTransferSession::new(MAX_SMALL_FILE_UPLOAD_BYTES);

    // Valid binary transfer: Begin -> Chunk -> End.
    session
        .handle_frame(
            FileTransferFrame::Begin {
                request_id: "req-up-1".to_owned(),
                metadata: FileBeginMetadata {
                    mime: "text/plain".to_owned(),
                    size: 11,
                    encoding: FileEncoding::Utf8,
                    modified_at: "2026-12-26T00:00:00.000Z".to_owned(),
                    revision: None,
                    file_name: Some("hello.txt".to_owned()),
                },
            },
            &store,
        )
        .unwrap();
    session
        .handle_frame(
            FileTransferFrame::Chunk {
                request_id: "req-up-1".to_owned(),
                payload: Bytes::from_static(b"hello "),
            },
            &store,
        )
        .unwrap();
    session
        .handle_frame(
            FileTransferFrame::Chunk {
                request_id: "req-up-1".to_owned(),
                payload: Bytes::from_static(b"world"),
            },
            &store,
        )
        .unwrap();
    let completed = session
        .handle_frame(
            FileTransferFrame::End {
                request_id: "req-up-1".to_owned(),
            },
            &store,
        )
        .unwrap()
        .expect("End completes upload");

    assert_eq!(completed.size, 11);
    assert_eq!(fs::read(&completed.stored_path).unwrap(), b"hello world");

    // Download token works and resolves safely.
    let token = store
        .issue_download_token(Path::new(&completed.stored_path))
        .unwrap();
    let resolved = store.consume_download_token(&token).unwrap();
    assert_eq!(resolved, completed.stored_path);

    // Attempting to issue a download token for client-keypair.json* MUST fail.
    let secret = home.path().join("client-keypair.json");
    fs::write(&secret, "{}").unwrap();
    assert!(store.issue_download_token(&secret).is_err());

    // Attempting to upload a file named client-keypair.json.tmp MUST fail immediately.
    let bad = session.handle_frame(
        FileTransferFrame::Begin {
            request_id: "req-bad".to_owned(),
            metadata: FileBeginMetadata {
                mime: "application/json".to_owned(),
                size: 2,
                encoding: FileEncoding::Utf8,
                modified_at: "2026-12-26T00:00:00.000Z".to_owned(),
                revision: None,
                file_name: Some("client-keypair.json.tmp".to_owned()),
            },
        },
        &store,
    );
    assert!(bad.is_err());
}
