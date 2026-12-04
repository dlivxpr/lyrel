use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{ContentLimits, ContentQuery, ContentResults, Host, MTime, SearchHit};
use crate::daemon::control::WATCH_COALESCE_WINDOW;

pub type Case = fn(h: &dyn Host, sandbox: &dyn Sandbox);

pub trait Sandbox {
    fn path(&self) -> &Path;

    fn symlink(&self, target: &Path, link: &Path) -> Option<io::Result<()>> {
        let _ = (target, link);
        None
    }
}

#[macro_export]
macro_rules! for_each_host_case {
    ($cb:ident $(, $extra:tt)*) => {
        $cb! {
            $($extra)*
            @cases
            read_dir_lists_and_sorts,
            read_dir_includes_hidden,
            read_dir_missing_is_not_found,
            read_dir_on_a_file_errors,
            read_dir_marks_dotgit_ignored,
            read_dir_applies_gitignore_chain,
            read_dir_without_root_ignores_nothing,
            read_dir_symlink_to_dir_is_dir,
            stat_reports_len_and_mtime,
            stat_missing_is_not_found,
            exists_matches_stat,
            canonicalize_resolves_dotdot,
            read_link_returns_raw_relative_and_dangling_target,
            read_link_rejects_real_copies_and_missing_entries,
            read_file_roundtrips_bytes,
            read_file_over_max_bytes_errors,
            read_file_on_a_dir_errors,
            open_read_segments_reassemble_one_version,
            open_read_rejects_missing_paths_and_directories,
            open_read_refuses_an_oversized_segment,
            open_read_detects_a_same_size_rewrite,
            open_read_detects_a_replacement,
            sqlite_schema_pages_and_typed_values,
            sqlite_wal_writer_keeps_one_read_view,
            sqlite_refuses_missing_non_database_and_directories,
            sqlite_reports_a_cancelled_page_without_retiring_the_view,
            sqlite_validates_identifiers_against_the_open_view,
            sqlite_filters_sorts_and_reads_values_in_bounded_chunks,
            write_file_creates_and_overwrites,
            write_file_reports_its_own_metadata,
            write_file_to_missing_parent_errors,
            create_file_new_rejects_existing,
            create_dir_non_recursive_needs_parent,
            create_dir_recursive_makes_chain,
            rename_moves_and_rejects_existing_target,
            rename_across_dirs_works,
            remove_file_then_missing,
            remove_dir_non_recursive_needs_empty,
            remove_dir_recursive_clears_tree,
            repo_root_finds_nearest_git,
            repo_root_handles_worktree_file,
            git_status_porcelain_reflects_changes,
            git_nonzero_exit_is_ok_not_err,
            git_that_cannot_run_is_err,
            git_optional_locks_env_is_set,
            git_terminal_prompt_is_disabled,
            git_blob_reads_one_bounded_revision_side,
            git_stdin_is_null,
            git_output_preserves_nul_bytes,
            git_args_survive_pathspec_magic,
            join_uses_host_separator,
            is_absolute_matches_host_semantics,
            search_is_breadth_first,
            search_skips_ignored_dirs,
            search_respects_limit,
            search_respects_max_dirs,
            search_content_reports_line_column_and_ranges,
            search_content_honours_gitignore_without_a_repo,
            search_content_skips_binary_and_oversized_files,
            search_content_caps_and_says_so,
            search_content_options_change_what_matches,
            search_content_rejects_a_bad_expression,
            shells_are_named_and_have_a_default,
            watch_reports_create_and_delete,
            watch_ignores_reads,
            watch_is_non_recursive,
            watch_set_dirs_adds_and_drops,
            watch_coalesces_within_window,
            watch_drop_unsubscribes,
            is_connected_is_true_when_healthy,
            id_is_stable_across_calls,
            separator_matches_hello,
            resolve_executable_finds_present_and_missing,
            stdio_roundtrips_stdin_stdout_stderr_and_exit,
            stdio_into_streams_bridges_io_and_stderr,
            stdio_backpressure_does_not_starve_rpc,
            stdio_close_terminates_and_reaps_child,
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __host_case_table {
    (@cases $($name:ident),* $(,)?) => {
                                pub const CASES: &[(&str, $crate::host::conformance::Case)] = &[
            $((stringify!($name), $name as $crate::host::conformance::Case)),*
        ];
    };
}

crate::for_each_host_case!(__host_case_table);

#[doc(hidden)]
#[macro_export]
macro_rules! __host_case_tests {
    (($factory:expr) @cases $($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                let (host, sandbox) = ($factory)();
                $crate::host::conformance::$name(&*host, &sandbox);
            }
        )*
    };
}

#[macro_export]
macro_rules! host_conformance_suite {
    ($modname:ident, $factory:expr) => {
        mod $modname {
            #[allow(unused_imports)]
            use super::*;
            use $crate::__host_case_tests;

            $crate::for_each_host_case!(__host_case_tests, ($factory));
        }
    };
}

const WATCH_TIMEOUT: Duration = Duration::from_secs(4);

const WATCH_QUIET: Duration = Duration::from_millis(1200);

fn write(h: &dyn Host, p: &Path, body: &str) {
    h.write_file(p, body.as_bytes())
        .unwrap_or_else(|e| panic!("write {}: {e}", p.display()));
}

fn put(h: &dyn Host, p: &Path, bytes: &[u8]) {
    h.write_file(p, bytes)
        .unwrap_or_else(|e| panic!("write {}: {e}", p.display()));
}

fn mkdir(h: &dyn Host, p: &Path) {
    h.create_dir(p, true)
        .unwrap_or_else(|e| panic!("mkdir {}: {e}", p.display()));
}

fn names(entries: &[super::Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}

fn hit_names(hits: &[SearchHit]) -> Vec<&str> {
    hits.iter().map(|h| h.name.as_str()).collect()
}

fn git_repo(h: &dyn Host, dir: &Path) -> Option<()> {
    let out = h.git(dir, &["init", "--quiet"]).ok()?;
    out.success().then_some(())?;
    // A developer's `status.showUntrackedFiles=no` would hide the files a
    // check just wrote.
    let out = h
        .git(dir, &["config", "status.showUntrackedFiles", "normal"])
        .ok()?;
    out.success().then_some(())
}

fn drain(sub: &super::WatchSub) {
    while sub.events().try_recv().is_ok() {}
}

fn await_event(sub: &super::WatchSub, name: &str) -> Option<Vec<PathBuf>> {
    let deadline = Instant::now() + WATCH_TIMEOUT;
    while Instant::now() < deadline {
        match sub.events().try_recv() {
            Ok(batch) => {
                if batch
                    .iter()
                    .any(|p| p.file_name().is_some_and(|n| n == name))
                {
                    return Some(batch);
                }
            }
            Err(smol::channel::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(25))
            }
            Err(smol::channel::TryRecvError::Closed) => return None,
        }
    }
    None
}

fn collect_batches(sub: &super::WatchSub, window: Duration) -> Vec<Vec<PathBuf>> {
    let deadline = Instant::now() + window;
    let mut out = Vec::new();
    while Instant::now() < deadline {
        match sub.events().try_recv() {
            Ok(batch) => out.push(batch),
            Err(smol::channel::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(smol::channel::TryRecvError::Closed) => break,
        }
    }
    out
}

pub fn read_dir_lists_and_sorts(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    mkdir(h, &h.join(sandbox, "src"));
    mkdir(h, &h.join(sandbox, "Assets"));
    write(h, &h.join(sandbox, "main.rs"), "");
    write(h, &h.join(sandbox, "Cargo.toml"), "");
    write(h, &h.join(sandbox, "zeta.txt"), "");

    let listed = h.read_dir(sandbox, None).unwrap();
    assert_eq!(
        names(&listed),
        vec!["Assets", "src", "Cargo.toml", "main.rs", "zeta.txt"],
        "directories first, then case-insensitive by name"
    );
}

pub fn read_dir_includes_hidden(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    write(h, &h.join(sandbox, ".hidden"), "");
    write(h, &h.join(sandbox, "visible"), "");
    let listed = h.read_dir(sandbox, None).unwrap();
    assert!(names(&listed).contains(&".hidden"), "{:?}", names(&listed));
}

pub fn read_dir_missing_is_not_found(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let err = h.read_dir(&h.join(sandbox, "nope"), None).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
}

pub fn read_dir_on_a_file_errors(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "file.txt");
    write(h, &f, "hi");
    assert!(h.read_dir(&f, None).is_err());
}

pub fn read_dir_marks_dotgit_ignored(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    mkdir(h, &h.join(sandbox, ".git"));
    write(h, &h.join(sandbox, "a.txt"), "");
    let listed = h.read_dir(sandbox, Some(sandbox)).unwrap();
    let git = listed
        .iter()
        .find(|e| e.name == ".git")
        .expect(".git listed");
    assert!(git.ignored, ".git is always ignored");
    let a = listed.iter().find(|e| e.name == "a.txt").unwrap();
    assert!(!a.ignored);
}

pub fn read_dir_applies_gitignore_chain(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    mkdir(h, &h.join(sandbox, "src"));
    write(h, &h.join(sandbox, ".gitignore"), "*.log\nbuild/\n");
    write(
        h,
        &h.join(&h.join(sandbox, "src"), ".gitignore"),
        "!keep.log\n",
    );
    write(h, &h.join(sandbox, "drop.log"), "");
    write(h, &h.join(&h.join(sandbox, "src"), "keep.log"), "");
    write(h, &h.join(&h.join(sandbox, "src"), "main.rs"), "");

    let ignored = |entries: &[super::Entry], name: &str| {
        entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .ignored
    };

    let top = h.read_dir(sandbox, Some(sandbox)).unwrap();
    assert!(ignored(&top, "drop.log"), "root pattern applies");
    assert!(!ignored(&top, "src"));

    let nested = h.read_dir(&h.join(sandbox, "src"), Some(sandbox)).unwrap();
    assert!(!ignored(&nested, "keep.log"), "the deeper whitelist wins");
    assert!(!ignored(&nested, "main.rs"));
}

pub fn read_dir_without_root_ignores_nothing(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    mkdir(h, &h.join(sandbox, ".git"));
    write(h, &h.join(sandbox, ".gitignore"), "*.log\n");
    write(h, &h.join(sandbox, "drop.log"), "");

    let listed = h.read_dir(sandbox, None).unwrap();
    for e in &listed {
        if e.name == ".git" {
            assert!(e.ignored, ".git is ignored even with no root");
        } else {
            assert!(
                !e.ignored,
                "{} should not be ignored without a root",
                e.name
            );
        }
    }
}

pub fn read_dir_symlink_to_dir_is_dir(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let target = h.join(sandbox, "real");
    let link = h.join(sandbox, "link");
    mkdir(h, &target);
    let Some(made) = sb.symlink(&target, &link) else {
        return;
    };
    if made.is_err() {
        return;
    }

    let listed = h.read_dir(sandbox, None).unwrap();
    let l = listed
        .iter()
        .find(|e| e.name == "link")
        .expect("link listed");
    assert!(l.is_dir, "a link to a directory resolves as a directory");
    assert!(l.is_symlink, "and still reports as a link");
}

pub fn read_link_returns_raw_relative_and_dangling_target(h: &dyn Host, sb: &dyn Sandbox) {
    let root = sb.path();
    let shared = h.join(root, "shared");
    let private = h.join(root, "private");
    mkdir(h, &shared);
    mkdir(h, &private);
    let payload = h.join(&shared, "SKILL.md");
    write(h, &payload, "shared content");
    let link = h.join(&private, "alias");
    let raw = Path::new("../shared");
    let Some(made) = sb.symlink(raw, &link) else {
        return;
    };
    made.expect("create isolated relative symlink");
    let other = h.join(root, "other");
    let copy = h.join(&private, "real-copy");
    mkdir(h, &other);
    mkdir(h, &copy);
    write(h, &h.join(&other, "SKILL.md"), "different target");
    write(h, &h.join(&copy, "SKILL.md"), "private copy");
    let unrelated = h.join(&private, "same-name-other-target");
    sb.symlink(Path::new("../other"), &unrelated)
        .expect("same sandbox supports symlinks")
        .unwrap();
    assert_eq!(h.read_link(&link).unwrap(), raw);
    assert_eq!(
        h.read_file(&h.join(&link, "SKILL.md"), 1024).unwrap(),
        b"shared content"
    );
    h.remove(&link, true).unwrap();
    assert_eq!(h.read_file(&payload, 1024).unwrap(), b"shared content");
    assert_eq!(
        h.read_link(&link).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(h.read_link(&unrelated).unwrap(), Path::new("../other"));
    assert_eq!(
        h.read_file(&h.join(&unrelated, "SKILL.md"), 1024).unwrap(),
        b"different target"
    );
    assert_eq!(
        h.read_file(&h.join(&copy, "SKILL.md"), 1024).unwrap(),
        b"private copy"
    );

    let dangling = h.join(&private, "dangling");
    sb.symlink(Path::new("../missing"), &dangling)
        .expect("same sandbox supports symlinks")
        .unwrap();
    assert_eq!(h.read_link(&dangling).unwrap(), Path::new("../missing"));
    h.remove(&dangling, false).unwrap();
    assert_eq!(
        h.read_link(&dangling).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

pub fn read_link_rejects_real_copies_and_missing_entries(h: &dyn Host, sb: &dyn Sandbox) {
    let copy = h.join(sb.path(), "real-copy");
    mkdir(h, &copy);
    let payload = h.join(&copy, "SKILL.md");
    write(h, &payload, "private content");
    assert!(
        h.read_link(&copy).is_err(),
        "a real directory is not a link"
    );
    assert!(h.read_link(&payload).is_err(), "a real file is not a link");
    let missing = h.join(sb.path(), "missing");
    assert_eq!(
        h.read_link(&missing).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(h.read_file(&payload, 1024).unwrap(), b"private content");
}

pub fn stat_reports_len_and_mtime(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "sized.txt");
    write(h, &f, "hello");
    let m = h.stat(&f).unwrap();
    assert_eq!(m.len, 5);
    assert!(!m.is_dir);
    assert!(!m.is_symlink);
    let mtime = m.mtime.expect("a real filesystem has mtimes");
    assert!(mtime > MTime { secs: 0, nanos: 0 }, "{mtime:?}");

    let d = h.join(sandbox, "adir");
    mkdir(h, &d);
    assert!(h.stat(&d).unwrap().is_dir);
}

pub fn stat_missing_is_not_found(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let err = h.stat(&h.join(sandbox, "ghost")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
}

pub fn exists_matches_stat(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "there.txt");
    write(h, &f, "x");
    assert_eq!(h.exists(&f), h.stat(&f).is_ok());
    assert!(h.exists(&f));

    let missing = h.join(sandbox, "not-there");
    assert_eq!(h.exists(&missing), h.stat(&missing).is_ok());
    assert!(!h.exists(&missing));

    let nested = h.join(&f, "child");
    assert_eq!(h.exists(&nested), h.stat(&nested).is_ok());
}

pub fn canonicalize_resolves_dotdot(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let a = h.join(sandbox, "a");
    let b = h.join(sandbox, "b");
    mkdir(h, &a);
    mkdir(h, &b);

    let round_about = h.join(&h.join(&a, ".."), "b");
    let canon = h.canonicalize(&round_about).unwrap();
    let direct = h.canonicalize(&b).unwrap();
    assert_eq!(canon, direct, "a/../b is b");
}

pub fn read_file_roundtrips_bytes(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "bytes.bin");
    let mut body: Vec<u8> = vec![0x00, 0xff, 0xfe, b'a', 0x00, 0x80];
    put(h, &f, &body);
    assert_eq!(h.read_file(&f, 1024).unwrap(), body);

    let big = h.join(sandbox, "big.bin");
    body = (0..10 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    put(h, &big, &body);
    let back = h.read_file(&big, 32 * 1024 * 1024).unwrap();
    assert_eq!(back.len(), body.len());
    assert!(back == body, "10MB body round-tripped byte for byte");
}

pub fn read_file_over_max_bytes_errors(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "fat.bin");
    put(h, &f, &vec![b'x'; 4096]);
    let err = h.read_file(&f, 1024).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::FileTooLarge, "{err}");
    assert_eq!(h.read_file(&f, 4096).unwrap().len(), 4096);
}

pub fn read_file_on_a_dir_errors(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let d = h.join(sandbox, "adir");
    mkdir(h, &d);
    assert!(h.read_file(&d, 1024 * 1024).is_err());
}

fn open_read_error(h: &dyn Host, path: &Path) -> io::Error {
    match h.open_read(path) {
        Ok(_) => panic!("opened a read session for {}", path.display()),
        Err(error) => error,
    }
}

fn restore_write_time(path: &Path, when: std::time::SystemTime) {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|e| panic!("open {} to restore mtime: {e}", path.display()));
    file.set_modified(when)
        .unwrap_or_else(|e| panic!("restore mtime of {}: {e}", path.display()));
}

pub fn open_read_segments_reassemble_one_version(h: &dyn Host, sb: &dyn Sandbox) {
    let body: Vec<u8> = (0..(1024 * 1024 + 123) as u32)
        .map(|i| (i % 251) as u8)
        .collect();
    let f = h.join(sb.path(), "segmented.bin");
    put(h, &f, &body);
    let mut reader = h.open_read(&f).unwrap();
    assert_eq!(reader.meta().len, body.len() as u64);
    let mut got = Vec::new();
    loop {
        let segment = reader
            .read_segment(crate::host::transfer::SEGMENT_BYTES)
            .unwrap();
        if segment.is_empty() {
            break;
        }
        assert!(
            segment.len() as u64 <= crate::host::transfer::SEGMENT_BYTES,
            "the host returned a segment over the transport unit"
        );
        got.extend_from_slice(&segment);
    }
    assert!(got == body, "1 MiB body reassembled byte for byte");
    assert!(
        reader.read_segment(16).unwrap().is_empty(),
        "end of the version stays empty"
    );
}

pub fn open_read_rejects_missing_paths_and_directories(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let missing = h.join(sandbox, "no-such-read.bin");
    assert_eq!(open_read_error(h, &missing).kind(), io::ErrorKind::NotFound);
    let dir = h.join(sandbox, "read-dir");
    mkdir(h, &dir);
    assert_eq!(open_read_error(h, &dir).kind(), io::ErrorKind::IsADirectory);
}

pub fn open_read_refuses_an_oversized_segment(h: &dyn Host, sb: &dyn Sandbox) {
    let f = h.join(sb.path(), "segments.bin");
    put(h, &f, &[b'x'; 64]);
    let mut reader = h.open_read(&f).unwrap();
    let error = reader
        .read_segment(crate::host::transfer::SEGMENT_BYTES_MAX + 1)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    assert_eq!(
        reader.read_segment(8).unwrap().len(),
        8,
        "the session survives a bad ask"
    );
}

pub fn open_read_detects_a_same_size_rewrite(h: &dyn Host, sb: &dyn Sandbox) {
    let f = h.join(sb.path(), "rewritten.bin");
    put(h, &f, &vec![b'a'; 8192]);
    let mtime = std::fs::metadata(&f).unwrap().modified().unwrap();
    let mut reader = h.open_read(&f).unwrap();
    let first = reader.read_segment(4096).unwrap();
    assert!(first.iter().all(|byte| *byte == b'a'));

    // Same length, same mtime — only change metadata can tell these apart.
    std::thread::sleep(Duration::from_millis(10));
    std::fs::write(&f, vec![b'b'; 8192]).unwrap();
    restore_write_time(&f, mtime);
    assert_eq!(
        std::fs::metadata(&f).unwrap().modified().unwrap(),
        mtime,
        "the test really restored the mtime"
    );
    assert_eq!(std::fs::metadata(&f).unwrap().len(), 8192);

    let error = reader.read_segment(4096).unwrap_err();
    assert!(
        crate::host::read::is_file_changed(&error),
        "a same-size rewrite with a restored mtime must invalidate the read: {error}"
    );
}

pub fn open_read_detects_a_replacement(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "replaced.bin");
    let other = h.join(sandbox, "replacement.tmp");
    put(h, &f, b"the first version of the file");
    put(h, &other, b"a replacement of the file!!!!");
    let mut reader = h.open_read(&f).unwrap();
    assert_eq!(reader.read_segment(3).unwrap(), b"the");
    std::fs::rename(&other, &f).expect("replace the file under the open session");
    let error = reader.read_segment(3).unwrap_err();
    assert!(
        crate::host::read::is_file_changed(&error),
        "an atomic replacement must invalidate the open version: {error}"
    );
}

pub fn write_file_creates_and_overwrites(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "doc.txt");
    let wrote = h.write_file(&f, b"first").unwrap();
    assert_eq!(h.read_file(&f, 1024).unwrap(), b"first");
    let first = h.stat(&f).unwrap();
    assert_eq!(first.len, 5);
    assert!(first.mtime.is_some());
    assert!(!first.is_dir);
    assert_eq!(
        wrote, first,
        "the write answers with the file it just wrote"
    );

    let wrote = h.write_file(&f, b"second-and-longer").unwrap();
    assert_eq!(h.read_file(&f, 1024).unwrap(), b"second-and-longer");
    let second = h.stat(&f).unwrap();
    assert_eq!(second.len, 17);
    assert!(second.mtime.is_some());
    assert_eq!(wrote.len, 17, "the overwrite reports the new length");
    assert_eq!(wrote, second);
}

pub fn write_file_reports_its_own_metadata(h: &dyn Host, sb: &dyn Sandbox) {
    let f = h.join(sb.path(), "baseline.txt");
    let wrote = h.write_file(&f, b"mine").unwrap();
    assert_eq!(wrote.len, 4);
    assert!(
        wrote.mtime.is_some(),
        "a save needs an mtime to compare with"
    );
    assert!(!wrote.is_dir);
    assert!(!wrote.is_symlink);

    let after = h.write_file(&f, b"theirs, longer").unwrap();
    assert_eq!(after.len, 14);
    assert_ne!(
        after, wrote,
        "a subsequent write must be distinguishable from ours"
    );
}

pub fn write_file_to_missing_parent_errors(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let parent = h.join(sandbox, "no-such-dir");
    let f = h.join(&parent, "doc.txt");
    let err = h.write_file(&f, b"x").unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
    assert!(!h.exists(&parent), "the parent must not have been created");
}

pub fn create_file_new_rejects_existing(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "fresh.txt");
    h.create_file_new(&f).unwrap();
    assert_eq!(h.stat(&f).unwrap().len, 0);

    h.write_file(&f, b"content").unwrap();
    let err = h.create_file_new(&f).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(
        h.read_file(&f, 1024).unwrap(),
        b"content",
        "the rejected create must not have truncated it"
    );
}

pub fn create_dir_non_recursive_needs_parent(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let deep = h.join(&h.join(sandbox, "a"), "b");
    let err = h.create_dir(&deep, false).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");

    let a = h.join(sandbox, "a");
    h.create_dir(&a, false).unwrap();
    h.create_dir(&deep, false).unwrap();
    assert!(h.stat(&deep).unwrap().is_dir);

    let err = h.create_dir(&a, false).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
}

pub fn create_dir_recursive_makes_chain(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let deep = h.join(&h.join(&h.join(sandbox, "x"), "y"), "z");
    h.create_dir(&deep, true).unwrap();
    assert!(h.stat(&deep).unwrap().is_dir);
    h.create_dir(&deep, true).unwrap();
    assert!(h.stat(&deep).unwrap().is_dir);
}

pub fn rename_moves_and_rejects_existing_target(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let a = h.join(sandbox, "a.txt");
    let b = h.join(sandbox, "b.txt");
    write(h, &a, "a");
    h.rename(&a, &b).unwrap();
    assert!(!h.exists(&a));
    assert_eq!(h.read_file(&b, 64).unwrap(), b"a");

    let c = h.join(sandbox, "c.txt");
    write(h, &c, "c");
    let err = h.rename(&c, &b).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(h.read_file(&b, 64).unwrap(), b"a", "target untouched");
    assert!(h.exists(&c), "source untouched");
}

pub fn rename_across_dirs_works(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let from_dir = h.join(sandbox, "from");
    let to_dir = h.join(sandbox, "to");
    mkdir(h, &from_dir);
    mkdir(h, &to_dir);
    let src = h.join(&from_dir, "f.txt");
    let dst = h.join(&to_dir, "f.txt");
    write(h, &src, "moved");

    h.rename(&src, &dst).unwrap();
    assert!(!h.exists(&src));
    assert_eq!(h.read_file(&dst, 64).unwrap(), b"moved");

    let sub = h.join(&from_dir, "sub");
    mkdir(h, &sub);
    let sub_dst = h.join(&to_dir, "sub");
    h.rename(&sub, &sub_dst).unwrap();
    assert!(h.stat(&sub_dst).unwrap().is_dir);
}

pub fn remove_file_then_missing(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "doomed.txt");
    write(h, &f, "x");
    h.remove(&f, false).unwrap();
    assert!(!h.exists(&f));
    let err = h.remove(&f, false).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
}

pub fn remove_dir_non_recursive_needs_empty(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let d = h.join(sandbox, "full");
    mkdir(h, &d);
    write(h, &h.join(&d, "child.txt"), "x");
    let err = h.remove(&d, false).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::DirectoryNotEmpty, "{err}");
    assert!(h.exists(&d));

    let empty = h.join(sandbox, "empty");
    mkdir(h, &empty);
    h.remove(&empty, false).unwrap();
    assert!(!h.exists(&empty));
}

pub fn remove_dir_recursive_clears_tree(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let root = h.join(sandbox, "tree");
    let deep = h.join(&h.join(&root, "a"), "b");
    mkdir(h, &deep);
    write(h, &h.join(&deep, "leaf.txt"), "x");
    write(h, &h.join(&root, "top.txt"), "x");

    h.remove(&root, true).unwrap();
    assert!(!h.exists(&root));
}

pub fn repo_root_finds_nearest_git(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let outside = h.join(sandbox, "outside");
    mkdir(h, &outside);
    let sandbox_root = h.repo_root(sandbox).unwrap();
    if sandbox_root.is_none() {
        assert_eq!(h.repo_root(&outside).unwrap(), None, "no repo, no root");
    }

    let repo = h.join(sandbox, "repo");
    mkdir(h, &h.join(&repo, ".git"));
    let deep = h.join(&h.join(&repo, "src"), "nested");
    mkdir(h, &deep);
    assert_eq!(h.repo_root(&deep).unwrap(), Some(repo.clone()));
    assert_eq!(h.repo_root(&repo).unwrap(), Some(repo));
}

pub fn repo_root_handles_worktree_file(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let wt = h.join(sandbox, "worktree");
    mkdir(h, &wt);
    write(
        h,
        &h.join(&wt, ".git"),
        "gitdir: /elsewhere/.git/worktrees/wt\n",
    );
    let deep = h.join(&wt, "src");
    mkdir(h, &deep);
    assert_eq!(h.repo_root(&deep).unwrap(), Some(wt));
}

pub fn git_status_porcelain_reflects_changes(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let repo = h.join(sandbox, "repo");
    mkdir(h, &repo);
    let Some(()) = git_repo(h, &repo) else { return };

    write(h, &h.join(&repo, "new.txt"), "hello");
    let out = h.git(&repo, &["status", "--porcelain"]).unwrap();
    assert!(out.success(), "status exited {:?}", out.status);
    assert!(
        out.stdout_trimmed().contains("new.txt"),
        "porcelain: {:?}",
        out.stdout_trimmed()
    );
}

pub fn git_nonzero_exit_is_ok_not_err(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let plain = h.join(sandbox, "not-a-repo");
    mkdir(h, &plain);
    let out = match h.git(&plain, &["rev-parse", "--show-toplevel"]) {
        Ok(out) => out,
        Err(_) => return,
    };
    if out.success() {
        return;
    }
    assert!(
        out.status.is_some(),
        "a failing git still exited with a code"
    );
    assert!(
        !out.stderr.is_empty(),
        "stderr is captured, not discarded — worktree errors are read from it"
    );
}

pub fn git_that_cannot_run_is_err(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let gone = h.join(sandbox, "no-such-directory");
    let err = h.git(&gone, &["status"]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
}

pub fn git_optional_locks_env_is_set(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let repo = h.join(sandbox, "repo");
    mkdir(h, &repo);
    let Some(()) = git_repo(h, &repo) else { return };

    let configured = h.git(
        &repo,
        &[
            "config",
            "alias.lyrelprobe",
            "!echo LOCKS=[$GIT_OPTIONAL_LOCKS]",
        ],
    );
    let Ok(out) = configured else { return };
    if !out.success() {
        return;
    }
    let Ok(out) = h.git(&repo, &["lyrelprobe"]) else {
        return;
    };
    if !out.success() {
        return;
    }
    assert!(
        out.stdout_trimmed().contains("LOCKS=[0]"),
        "GIT_OPTIONAL_LOCKS must reach git: {:?}",
        out.stdout_trimmed()
    );
}

pub fn git_terminal_prompt_is_disabled(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let repo = h.join(sandbox, "repo");
    mkdir(h, &repo);
    let Some(()) = git_repo(h, &repo) else { return };

    // Failures past this point assert rather than return: a broken alias or a
    // failing run is exactly a git that misbehaved, and returning would make
    // this case pass vacuously in precisely that situation.
    let out = h
        .git(
            &repo,
            &[
                "config",
                "alias.lyrelprompt",
                "!echo PROMPT=[$GIT_TERMINAL_PROMPT] REQUIRE=[$SSH_ASKPASS_REQUIRE]",
            ],
        )
        .unwrap();
    assert!(
        out.success(),
        "config exited {:?}: {:?}",
        out.status,
        out.stderr_trimmed()
    );
    let out = h.git(&repo, &["lyrelprompt"]).unwrap();
    assert!(
        out.success(),
        "alias run exited {:?}: {:?}",
        out.status,
        out.stderr_trimmed()
    );
    // A `push` that stops to ask for a username never comes back — and on the
    // far side of a control link there is no terminal to answer at anyway. The
    // remote host inherits this from the server's own local host, so both ends
    // have to agree.
    let text = out.stdout_trimmed();
    assert!(
        text.contains("PROMPT=[0]"),
        "GIT_TERMINAL_PROMPT must reach git: {text:?}"
    );
    assert!(
        text.contains("REQUIRE=[never]"),
        "SSH_ASKPASS_REQUIRE must reach git: {text:?}"
    );
}

pub fn git_blob_reads_one_bounded_revision_side(h: &dyn Host, sb: &dyn Sandbox) {
    let repo = h.join(sb.path(), "blob-repo");
    mkdir(h, &repo);
    let Some(()) = git_repo(h, &repo) else { return };
    let out = h.git(&repo, &["config", "core.autocrlf", "false"]).unwrap();
    assert!(out.success(), "config exited {:?}", out.status);

    let index_body = b"fn v1() {}\n";
    put(h, &h.join(&repo, "a.rs"), index_body);
    let out = h.git(&repo, &["add", "a.rs"]).unwrap();
    assert!(out.success(), "add exited {:?}", out.status);
    // The worktree moves on while the index keeps v1: the old side of a
    // staged-then-edited comparison reads the index, never this file.
    put(h, &h.join(&repo, "a.rs"), b"fn v3() {}\n");
    assert_eq!(
        h.git_blob(&repo, ":a.rs", 1024).unwrap().unwrap(),
        index_body,
        "the index side keeps the staged version whatever the worktree does"
    );
    assert_eq!(
        h.git_blob(&repo, "HEAD:a.rs", 1024).unwrap(),
        None,
        "an unborn revision has no side, which Git defines as empty"
    );
    assert_eq!(h.git_blob(&repo, ":missing.rs", 1024).unwrap(), None);
    let error = h.git_blob(&repo, ":a.rs", 4).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge, "{error}");
    // The sandbox root is not a repository: a repository-level failure is an
    // error, never a side Git defines as empty.
    let error = h.git_blob(sb.path(), "HEAD:a.rs", 1024).unwrap_err();
    assert!(
        error.to_string().contains("git could not read"),
        "a broken repository is named, not drawn as an empty side: {error}"
    );
}

pub fn git_stdin_is_null(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let repo = h.join(sandbox, "repo");
    mkdir(h, &repo);

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| {
            let _ = tx.send(h.git(&repo, &["stripspace"]).map(|o| o.stdout));
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(stdout)) => assert!(stdout.is_empty(), "stripspace read something from stdin"),
            Ok(Err(_)) => {}
            Err(_) => panic!("git blocked on stdin — it must be nulled"),
        }
    });
}

pub fn git_output_preserves_nul_bytes(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let repo = h.join(sandbox, "repo");
    mkdir(h, &repo);
    let Some(()) = git_repo(h, &repo) else { return };

    write(h, &h.join(&repo, "one two.txt"), "x");
    write(h, &h.join(&repo, "three.txt"), "y");
    let out = h.git(&repo, &["status", "--porcelain=v2", "-z"]).unwrap();
    assert!(
        out.success(),
        "status exited {:?}: {:?}",
        out.status,
        out.stderr_trimmed()
    );

    // `git` hands back bytes, not lines. The `-z` formats are the only ones
    // whose paths are unambiguous, and the SCM panel reads them through this
    // method precisely because `git_lines` cannot: it splits on newlines and
    // rejoins with them, which turns a NUL stream into mush.
    assert!(
        out.stdout.contains(&0),
        "`-z` came back with no NUL at all: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        !out.stdout.contains(&b'\n'),
        "`-z` records were re-terminated with newlines: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        contains_bytes(&out.stdout, b"one two.txt"),
        "the raw, unquoted path did not survive: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
}

pub fn git_args_survive_pathspec_magic(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let repo = h.join(sandbox, "repo");
    mkdir(h, &repo);
    let Some(()) = git_repo(h, &repo) else { return };

    // Staging a single file means naming it as a pathspec, and a name with
    // glob characters only stages itself behind `:(literal)`. Nothing between
    // here and git may re-split, re-quote or shell-expand that argument.
    let name = "a[b].txt";
    write(h, &h.join(&repo, name), "x");
    let added = h.git(&repo, &["add", "--", ":(literal)a[b].txt"]).unwrap();
    assert!(
        added.success(),
        "add exited {:?}: {:?}",
        added.status,
        added.stderr_trimmed()
    );

    let out = h.git(&repo, &["status", "--porcelain"]).unwrap();
    let text = out.stdout_trimmed();
    assert!(
        text.lines().any(|l| l.starts_with('A') && l.contains(name)),
        "`:(literal)` did not reach git intact: {text:?}"
    );
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn join_uses_host_separator(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let sep = h.separator();
    let joined = h.join(sandbox, "child");
    let text = joined.to_string_lossy();
    assert!(text.ends_with(&format!("{sep}child")), "{text}");
    assert!(
        text.starts_with(&*sandbox.to_string_lossy()),
        "{text} should extend {}",
        sandbox.display()
    );
    let deep = h.join(&joined, "grand");
    assert!(
        deep.to_string_lossy()
            .ends_with(&format!("child{sep}grand"))
    );
}

pub fn is_absolute_matches_host_semantics(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    assert!(
        h.is_absolute(sandbox),
        "a sandbox path is absolute on its own host: {}",
        sandbox.display()
    );
    assert!(h.is_absolute(&h.join(sandbox, "child")));
    assert!(!h.is_absolute(Path::new("relative/path")));
    assert!(!h.is_absolute(Path::new("child.txt")));
}

pub fn search_is_breadth_first(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    write(h, &h.join(sandbox, "target-top.txt"), "");
    let deep = h.join(&h.join(sandbox, "a"), "b");
    mkdir(h, &deep);
    write(h, &h.join(&deep, "target-deep.txt"), "");

    let hits = h
        .search(&[sandbox.to_path_buf()], "target", 100, 2000, false)
        .unwrap();
    let names = hit_names(&hits);
    let top = names.iter().position(|n| *n == "target-top.txt");
    let deep_pos = names.iter().position(|n| *n == "target-deep.txt");
    assert!(top.is_some() && deep_pos.is_some(), "{names:?}");
    assert!(top < deep_pos, "shallow before deep: {names:?}");
}

pub fn search_skips_ignored_dirs(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    write(h, &h.join(sandbox, ".gitignore"), "node_modules/\n");
    let nm = h.join(sandbox, "node_modules");
    mkdir(h, &nm);
    write(h, &h.join(&nm, "needle.js"), "");
    write(h, &h.join(sandbox, "needle.rs"), "");

    let hits = h
        .search(&[sandbox.to_path_buf()], "needle", 100, 2000, false)
        .unwrap();
    assert_eq!(
        hit_names(&hits),
        vec!["needle.rs"],
        "{:?}",
        hit_names(&hits)
    );

    let hits = h
        .search(&[sandbox.to_path_buf()], "needle", 100, 2000, true)
        .unwrap();
    let mut names = hit_names(&hits);
    names.sort_unstable();
    assert_eq!(names, vec!["needle.js", "needle.rs"]);
}

pub fn search_respects_limit(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    for i in 0..10 {
        write(h, &h.join(sandbox, &format!("match{i}.txt")), "");
    }
    let hits = h
        .search(&[sandbox.to_path_buf()], "match", 3, 2000, false)
        .unwrap();
    assert_eq!(hits.len(), 3, "{:?}", hit_names(&hits));
}

pub fn search_respects_max_dirs(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let mut dir = sandbox.to_path_buf();
    for i in 0..12 {
        dir = h.join(&dir, &format!("d{i}"));
    }
    mkdir(h, &dir);
    write(h, &h.join(&dir, "needle.txt"), "");

    let hits = h
        .search(&[sandbox.to_path_buf()], "needle", 100, 2, false)
        .unwrap();
    assert!(
        hits.is_empty(),
        "the budget should stop the walk long before the leaf: {:?}",
        hit_names(&hits)
    );

    let hits = h
        .search(&[sandbox.to_path_buf()], "needle", 100, 2000, false)
        .unwrap();
    assert_eq!(hit_names(&hits), vec!["needle.txt"]);
}

fn content(
    h: &dyn Host,
    root: &Path,
    query: ContentQuery,
    limits: ContentLimits,
) -> ContentResults {
    h.search_content(&[root.to_path_buf()], &query, &limits)
        .unwrap_or_else(|e| panic!("search_content {query:?}: {e}"))
}

fn text_query(pattern: &str) -> ContentQuery {
    ContentQuery {
        pattern: pattern.into(),
        ..ContentQuery::default()
    }
}

fn hit_files(found: &ContentResults) -> Vec<String> {
    let mut names: Vec<String> = found
        .hits
        .iter()
        .filter_map(|h| h.path.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    names.dedup();
    names
}

pub fn search_content_reports_line_column_and_ranges(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let src = h.join(sandbox, "src");
    mkdir(h, &src);
    write(
        h,
        &h.join(&src, "lib.rs"),
        "fn main() {}\n\n    let needle = 1; // needle\n",
    );
    write(h, &h.join(sandbox, "notes.txt"), "no match here\n");

    let found = content(h, sandbox, text_query("needle"), ContentLimits::default());
    assert!(!found.truncated);
    assert_eq!(found.files_searched, 2);
    assert_eq!(found.hits.len(), 1, "one hit per line: {:?}", found.hits);
    let hit = &found.hits[0];
    assert_eq!(hit.path, h.join(&src, "lib.rs"), "an absolute host path");
    assert_eq!((hit.line, hit.column), (3, 9));
    assert_eq!(hit.text, "let needle = 1; // needle");
    let marked: Vec<&str> = hit
        .ranges
        .iter()
        .map(|r| &hit.text[r.start as usize..r.end as usize])
        .collect();
    assert_eq!(marked, vec!["needle", "needle"]);
}

pub fn search_content_honours_gitignore_without_a_repo(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    write(h, &h.join(sandbox, ".gitignore"), "build/\n*.log\n");
    let build = h.join(sandbox, "build");
    mkdir(h, &build);
    write(h, &h.join(&build, "out.rs"), "needle\n");
    write(h, &h.join(sandbox, "trace.log"), "needle\n");
    let dot = h.join(sandbox, ".cache");
    mkdir(h, &dot);
    write(h, &h.join(&dot, "hidden.rs"), "needle\n");
    write(h, &h.join(sandbox, "kept.rs"), "needle\n");

    let found = content(h, sandbox, text_query("needle"), ContentLimits::default());
    assert_eq!(hit_files(&found), vec!["kept.rs"]);

    let everything = ContentQuery {
        show_hidden: true,
        ..text_query("needle")
    };
    let mut all = hit_files(&content(h, sandbox, everything, ContentLimits::default()));
    all.sort_unstable();
    assert_eq!(all, vec!["hidden.rs", "kept.rs", "out.rs", "trace.log"]);
}

pub fn search_content_skips_binary_and_oversized_files(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    put(h, &h.join(sandbox, "blob.bin"), b"needle\0\x01\x02");
    write(h, &h.join(sandbox, "big.txt"), &"needle\n".repeat(200));
    write(h, &h.join(sandbox, "small.txt"), "needle\n");
    put(h, &h.join(sandbox, "latin1.txt"), b"caf\xe9 needle\n");

    let limits = ContentLimits {
        max_file_bytes: 100,
        ..ContentLimits::default()
    };
    let found = content(h, sandbox, text_query("needle"), limits);
    let mut files = hit_files(&found);
    files.sort_unstable();
    assert_eq!(
        files,
        vec!["latin1.txt", "small.txt"],
        "binary and oversized files are stepped past; bad UTF-8 is not"
    );
}

pub fn search_content_caps_and_says_so(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    for i in 0..5 {
        write(h, &h.join(sandbox, &format!("f{i}.txt")), "x\nx\nx\n");
    }

    let exact = content(h, sandbox, text_query("x"), ContentLimits::default());
    assert_eq!(exact.hits.len(), 15);
    assert!(!exact.truncated, "everything found is not truncated");

    let total = ContentLimits {
        max_hits: 4,
        ..ContentLimits::default()
    };
    let capped = content(h, sandbox, text_query("x"), total);
    assert_eq!(capped.hits.len(), 4);
    assert!(capped.truncated);

    let per_file = ContentLimits {
        max_hits_per_file: 1,
        ..ContentLimits::default()
    };
    let capped = content(h, sandbox, text_query("x"), per_file);
    assert_eq!(capped.hits.len(), 5, "one line from each file");
    assert!(capped.truncated);

    let files = ContentLimits {
        max_files: 2,
        ..ContentLimits::default()
    };
    let capped = content(h, sandbox, text_query("x"), files);
    assert_eq!(capped.files_searched, 2);
    assert_eq!(capped.hits.len(), 6);
    assert!(capped.truncated);
}

pub fn search_content_options_change_what_matches(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    write(
        h,
        &h.join(sandbox, "a.rs"),
        "Widget\nwidget\nwidgets\nfn widget_new()\n",
    );
    let lines = |q: ContentQuery| -> Vec<u32> {
        content(h, sandbox, q, ContentLimits::default())
            .hits
            .iter()
            .map(|hit| hit.line)
            .collect()
    };
    assert_eq!(lines(text_query("widget")), vec![1, 2, 3, 4]);
    assert_eq!(
        lines(ContentQuery {
            case_sensitive: true,
            ..text_query("Widget")
        }),
        vec![1]
    );
    assert_eq!(
        lines(ContentQuery {
            whole_word: true,
            ..text_query("widget")
        }),
        vec![1, 2]
    );
    assert_eq!(
        lines(ContentQuery {
            regex: true,
            ..text_query(r"^widgets?$")
        }),
        vec![1, 2, 3]
    );
    assert!(
        lines(text_query("widget.")).is_empty(),
        "literal by default"
    );
}

pub fn search_content_rejects_a_bad_expression(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    write(h, &h.join(sandbox, "a.rs"), "(\n");
    let bad = ContentQuery {
        regex: true,
        ..text_query("(")
    };
    let e = h
        .search_content(&[sandbox.to_path_buf()], &bad, &ContentLimits::default())
        .unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");

    let literal = content(h, sandbox, text_query("("), ContentLimits::default());
    assert_eq!(
        literal.hits.len(),
        1,
        "the same text, taken literally, is fine"
    );
}

pub fn shells_are_named_and_have_a_default(h: &dyn Host, _sb: &dyn Sandbox) {
    let inv = h.shells().expect("a host can list its shells");
    assert!(
        !inv.default_name.trim().is_empty(),
        "no default shell name to tag the menu with"
    );
    let mut seen = std::collections::HashSet::new();
    for shell in &inv.shells {
        assert!(!shell.label.trim().is_empty(), "a shell row with no label");
        assert!(
            !shell.program.trim().is_empty(),
            "shell {:?} has nothing to spawn",
            shell.label
        );
        assert!(
            seen.insert(shell.label.clone()),
            "{:?} is listed twice",
            shell.label
        );
    }
}

pub fn watch_reports_create_and_delete(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let sub = h.watch(&[sandbox.to_path_buf()]).unwrap();
    drain(&sub);

    let f = h.join(sandbox, "watched.txt");
    write(h, &f, "hello");
    assert!(
        await_event(&sub, "watched.txt").is_some(),
        "no event for the create"
    );

    drain(&sub);
    h.remove(&f, false).unwrap();
    assert!(
        await_event(&sub, "watched.txt").is_some(),
        "no event for the delete"
    );
}

/// Reading a watched file is not a change.
///
/// The one case where a watch can feed itself: every consumer answers an event
/// by reading the directory it came from, so if a read is an event, the answer
/// asks the question again. `notify`'s inotify backend subscribes to `IN_OPEN`,
/// which makes this reachable on Linux and only there — an idle Source Control
/// panel ran `git status -uall` about 2.6 times a second before this was
/// filtered (issue #523). macOS passes this trivially, which is exactly why it
/// has to be a conformance case rather than a platform test.
pub fn watch_ignores_reads(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let f = h.join(sandbox, "read-me.txt");
    write(h, &f, "hello");

    let sub = h.watch(&[sandbox.to_path_buf()]).unwrap();
    // The file this asserts about is created *before* the watch, so the drain
    // has to come after the tail of that create can still arrive — FSEvents
    // will hand one over a beat late, and a stale create is indistinguishable
    // here from the reads below reporting.
    std::thread::sleep(WATCH_QUIET);
    drain(&sub);

    for _ in 0..5 {
        h.read_file(&f, 1 << 20)
            .expect("the watched file reads back");
    }
    std::thread::sleep(WATCH_QUIET);

    let batches = collect_batches(&sub, Duration::from_millis(200));
    let leaked: Vec<&PathBuf> = batches
        .iter()
        .flatten()
        .filter(|p| p.file_name().is_some_and(|n| n == "read-me.txt"))
        .collect();
    assert!(
        leaked.is_empty(),
        "reading a watched file reported as a change, so a watch can feed \
         itself: {leaked:?}"
    );
}

pub fn watch_is_non_recursive(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let sub_dir = h.join(sandbox, "child");
    mkdir(h, &sub_dir);

    let sub = h.watch(&[sandbox.to_path_buf()]).unwrap();
    drain(&sub);

    write(h, &h.join(&sub_dir, "deep.txt"), "x");
    std::thread::sleep(WATCH_QUIET);
    let batches = collect_batches(&sub, Duration::from_millis(200));
    let leaked: Vec<&PathBuf> = batches
        .iter()
        .flatten()
        .filter(|p| p.file_name().is_some_and(|n| n == "deep.txt"))
        .collect();
    assert!(
        leaked.is_empty(),
        "a change inside an unwatched subdirectory leaked: {leaked:?}"
    );
}

pub fn watch_set_dirs_adds_and_drops(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let a = h.join(sandbox, "a");
    let b = h.join(sandbox, "b");
    mkdir(h, &a);
    mkdir(h, &b);

    let sub = h.watch(std::slice::from_ref(&a)).unwrap();
    drain(&sub);

    sub.set_dirs(std::slice::from_ref(&b)).unwrap();
    drain(&sub);

    write(h, &h.join(&b, "in-b.txt"), "x");
    assert!(
        await_event(&sub, "in-b.txt").is_some(),
        "the added directory should report"
    );

    drain(&sub);
    write(h, &h.join(&a, "in-a.txt"), "x");
    std::thread::sleep(WATCH_QUIET);
    let batches = collect_batches(&sub, Duration::from_millis(200));
    let leaked: Vec<&PathBuf> = batches
        .iter()
        .flatten()
        .filter(|p| p.file_name().is_some_and(|n| n == "in-a.txt"))
        .collect();
    assert!(
        leaked.is_empty(),
        "the dropped directory still reports: {leaked:?}"
    );
}

pub fn watch_coalesces_within_window(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let sub = h.watch(&[sandbox.to_path_buf()]).unwrap();
    drain(&sub);

    let f = h.join(sandbox, "busy.txt");
    let started = Instant::now();
    for i in 0..50 {
        put(h, &f, format!("{i}").as_bytes());
    }
    let burst = started.elapsed();

    let batches = collect_batches(&sub, Duration::from_secs(2));
    let with_file: Vec<&Vec<PathBuf>> = batches
        .iter()
        .filter(|b| {
            b.iter()
                .any(|p| p.file_name().is_some_and(|n| n == "busy.txt"))
        })
        .collect();
    assert!(!with_file.is_empty(), "the burst produced no events at all");
    let windows = burst
        .as_millis()
        .div_ceil(WATCH_COALESCE_WINDOW.as_millis())
        .max(1) as usize;
    let allowed = windows + 2;
    assert!(
        with_file.len() <= allowed,
        "50 writes taking {burst:?} coalesced into {} batches, more than the \
         {allowed} the elapsed windows allow",
        with_file.len()
    );
    for batch in &with_file {
        let hits = batch
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == "busy.txt"))
            .count();
        assert_eq!(hits, 1, "paths are deduplicated within a batch");
    }
}

pub fn watch_drop_unsubscribes(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let sub = h.watch(&[sandbox.to_path_buf()]).unwrap();
    drain(&sub);
    let rx = sub.events().clone();
    drop(sub);

    write(h, &h.join(sandbox, "after.txt"), "x");
    std::thread::sleep(WATCH_QUIET);

    loop {
        match rx.try_recv() {
            Ok(batch) => assert!(
                !batch
                    .iter()
                    .any(|p| p.file_name().is_some_and(|n| n == "after.txt")),
                "events kept coming after the subscription was dropped"
            ),
            Err(smol::channel::TryRecvError::Empty) => break,
            Err(smol::channel::TryRecvError::Closed) => break,
        }
    }
}

pub fn is_connected_is_true_when_healthy(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    assert!(h.is_connected());
    let _ = h.read_dir(sandbox, None).unwrap();
    assert!(h.is_connected());
}

pub fn id_is_stable_across_calls(h: &dyn Host, _sb: &dyn Sandbox) {
    let first = h.id();
    for _ in 0..8 {
        assert_eq!(h.id(), first);
    }
}

pub fn separator_matches_hello(h: &dyn Host, sb: &dyn Sandbox) {
    let sandbox = sb.path();
    let sep = h.separator();
    assert_eq!(sep, h.separator());
    assert!(
        h.join(sandbox, "x").to_string_lossy().contains(sep),
        "join must use the reported separator"
    );
}

fn sqlite_query(h: &dyn Host, view: u64, table: &str) -> crate::host::sqlite::SqliteQuery {
    let cancel = crate::host::sqlite::SqliteCancel::default();
    let columns = h.sqlite_columns(view, table, &cancel).unwrap();
    crate::host::sqlite::SqliteQuery {
        table: table.to_owned(),
        columns: columns.names,
        order: columns.order,
        ..crate::host::sqlite::SqliteQuery::default()
    }
}

fn sqlite_text(value: &crate::host::sqlite::SqliteValue) -> Option<&[u8]> {
    match value {
        crate::host::sqlite::SqliteValue::Text { preview, .. } => Some(preview),
        _ => None,
    }
}

fn sqlite_sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn sqlite_checkpoint(write: &rusqlite::Connection) -> i64 {
    write
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
        .unwrap()
}

pub fn sqlite_schema_pages_and_typed_values(h: &dyn Host, sb: &dyn Sandbox) {
    use crate::host::sqlite::{SqliteCancel, SqliteObjectKind, SqliteValue, is_stale_view};
    let path = h.join(sb.path(), "conformance.sqlite");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(include_str!("../../tests/fixtures/glim-reader-sqlite.sql"))
            .unwrap();
        connection
            .execute_batch(
                "CREATE TABLE typed(n, r, t, b);\
                 INSERT INTO typed VALUES (9007199254740993, 3.5, CAST(x'C3A9' AS TEXT), x'00ff');\
                 INSERT INTO typed VALUES (NULL, 1e400, CAST(x'FF41' AS TEXT), NULL);",
            )
            .unwrap();
    }
    let cancel = SqliteCancel::default();
    let opened = h.sqlite_open(&path, &cancel).unwrap();
    assert_ne!(opened.view, 0);
    assert_eq!(opened.journal_mode, "delete");
    assert!(opened.idle_millis > 0 && opened.max_age_millis >= opened.idle_millis);
    let alpha = opened
        .objects
        .iter()
        .find(|object| object.name == "alpha")
        .expect("the table is in the schema");
    assert_eq!(alpha.kind, SqliteObjectKind::Table);
    assert!(alpha.sql.contains("CREATE TABLE alpha"));
    assert!(opened.objects.iter().any(|object| object.name == "beta"));

    let mut query = sqlite_query(h, opened.view, "alpha");
    assert_eq!(query.columns[1], "名,称");
    assert_eq!(h.sqlite_count(opened.view, &query, &cancel).unwrap(), 520);
    let first = h.sqlite_page(opened.view, &query, &cancel).unwrap();
    assert_eq!(first.rows.len(), 500);
    assert!(first.more);
    query.page = 1;
    let second = h.sqlite_page(opened.view, &query, &cancel).unwrap();
    assert_eq!(second.rows.len(), 20);
    assert!(!second.more);
    assert_eq!(
        sqlite_text(&second.rows[19][1]).unwrap(),
        "中文 520".as_bytes()
    );

    let typed = sqlite_query(h, opened.view, "typed");
    let page = h.sqlite_page(opened.view, &typed, &cancel).unwrap();
    assert_eq!(
        page.rows[0][0],
        SqliteValue::Integer {
            value: 9007199254740993
        }
    );
    assert_eq!(page.rows[0][1].real_value(), Some(3.5));
    assert_eq!(sqlite_text(&page.rows[0][2]).unwrap(), &[0xc3, 0xa9]);
    assert!(matches!(page.rows[0][3], SqliteValue::Blob { .. }));
    assert_eq!(page.rows[1][0], SqliteValue::Null);
    assert!(page.rows[1][1].real_value().is_some_and(f64::is_infinite));
    assert_eq!(sqlite_text(&page.rows[1][2]).unwrap(), &[0xff, b'A']);
    assert_eq!(page.rows[1][3], SqliteValue::Null);

    h.sqlite_close(opened.view);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match h.sqlite_page(opened.view, &query, &cancel) {
            Err(error) if is_stale_view(&error) => break,
            // Over remote stdio, `sqlite_close` can race with an in-flight
            // `sqlite_page` and interrupt it before the view table entry is
            // gone; retry until the closed view reports stale.
            Err(error)
                if (error.kind() == io::ErrorKind::Interrupted
                    || error.to_string().contains("interrupted"))
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(_) => panic!("the closed read view still answered a page"),
            Err(error) => panic!("unexpected error after close: {error}"),
        }
    }
}

pub fn sqlite_wal_writer_keeps_one_read_view(h: &dyn Host, sb: &dyn Sandbox) {
    use crate::host::sqlite::SqliteCancel;
    let path = h.join(sb.path(), "wal.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.busy_timeout(Duration::ZERO).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;\
             CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT);\
             INSERT INTO items(value) VALUES ('one'),('two'),('three'),('four'),('five');",
        )
        .unwrap();
    let cancel = SqliteCancel::default();
    let opened = h.sqlite_open(&path, &cancel).unwrap();
    assert_eq!(opened.journal_mode, "wal");
    let query = sqlite_query(h, opened.view, "items");
    assert_eq!(h.sqlite_count(opened.view, &query, &cancel).unwrap(), 5);

    writer
        .execute("INSERT INTO items(value) VALUES ('six')", [])
        .unwrap();
    // The view opened before the commit keeps its snapshot.
    assert_eq!(h.sqlite_count(opened.view, &query, &cancel).unwrap(), 5);
    let page = h.sqlite_page(opened.view, &query, &cancel).unwrap();
    assert_eq!(page.rows.len(), 5);

    // Only the refreshed view, and only after the writer finished, may change
    // what is counted; from here on the source is quiescent.
    let main_before = std::fs::read(&path).unwrap();
    let wal_before = std::fs::read(sqlite_sidecar(&path, "-wal")).unwrap();
    let refreshed = h.sqlite_open(&path, &cancel).unwrap();
    assert_ne!(refreshed.view, opened.view);
    let refreshed_query = sqlite_query(h, refreshed.view, "items");
    assert_eq!(
        h.sqlite_count(refreshed.view, &refreshed_query, &cancel)
            .unwrap(),
        6
    );
    assert_eq!(std::fs::read(&path).unwrap(), main_before);
    assert_eq!(
        std::fs::read(sqlite_sidecar(&path, "-wal")).unwrap(),
        wal_before
    );
    assert!(!sqlite_sidecar(&path, "-journal").exists());

    // An open read view holds a read mark; closing both (a posted close on a
    // remote Host) lets the writer checkpoint again.
    assert_eq!(sqlite_checkpoint(&writer), 1);
    h.sqlite_close(opened.view);
    h.sqlite_close(refreshed.view);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if sqlite_checkpoint(&writer) == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "closing the read views did not release their read transactions"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn sqlite_refuses_missing_non_database_and_directories(h: &dyn Host, sb: &dyn Sandbox) {
    use crate::host::sqlite::SqliteCancel;
    let cancel = SqliteCancel::default();
    let missing = h.join(sb.path(), "missing.sqlite");
    let error = h.sqlite_open(&missing, &cancel).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(!missing.exists());

    let text = h.join(sb.path(), "not-a-database.db");
    write(h, &text, "hello");
    let error = h.sqlite_open(&text, &cancel).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");

    let directory = h.join(sb.path(), "folder.sqlite");
    h.create_dir(&directory, false).unwrap();
    let error = h.sqlite_open(&directory, &cancel).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::IsADirectory, "{error}");
}

pub fn sqlite_reports_a_cancelled_page_without_retiring_the_view(h: &dyn Host, sb: &dyn Sandbox) {
    use crate::host::sqlite::SqliteCancel;
    let path = h.join(sb.path(), "cancel.sqlite");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE items(id INTEGER); INSERT INTO items VALUES (1);\
                 CREATE VIEW slow AS WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n) SELECT x FROM n;",
            )
            .unwrap();
    }
    let cancel = SqliteCancel::default();
    let opened = h.sqlite_open(&path, &cancel).unwrap();
    let mut slow = sqlite_query(h, opened.view, "slow");
    slow.seconds = crate::host::sqlite::QUERY_SECONDS_MAX;
    let page_cancel = SqliteCancel::new();
    let error = std::thread::scope(|scope| {
        let worker = {
            let page_cancel = page_cancel.clone();
            let slow = slow.clone();
            scope.spawn(move || h.sqlite_page(opened.view, &slow, &page_cancel))
        };
        std::thread::sleep(Duration::from_millis(150));
        page_cancel.cancel();
        worker.join().unwrap().unwrap_err()
    });
    assert_eq!(error.kind(), io::ErrorKind::Interrupted, "{error}");

    // The cancellation was bound to that request; the view and its next page
    // are still usable.
    let items = sqlite_query(h, opened.view, "items");
    let page = h
        .sqlite_page(opened.view, &items, &SqliteCancel::default())
        .unwrap();
    assert_eq!(page.rows.len(), 1);
}

pub fn sqlite_validates_identifiers_against_the_open_view(h: &dyn Host, sb: &dyn Sandbox) {
    use crate::host::sqlite::{SqliteCancel, SqliteQuery};
    let path = h.join(sb.path(), "validate.sqlite");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE t(id INTEGER); INSERT INTO t VALUES (1);")
            .unwrap();
    }
    let cancel = SqliteCancel::default();
    let opened = h.sqlite_open(&path, &cancel).unwrap();
    let mut query = sqlite_query(h, opened.view, "t");
    query.columns = vec!["missing\"column".into()];
    let error = h.sqlite_page(opened.view, &query, &cancel).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    let error = h
        .sqlite_columns(opened.view, "no_such_table", &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    let empty = SqliteQuery {
        table: "t".into(),
        ..SqliteQuery::default()
    };
    let error = h.sqlite_page(opened.view, &empty, &cancel).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    h.sqlite_close(opened.view);
    h.sqlite_close(opened.view);
}

/// The visible filter, the three-state sort and the chunked complete value
/// the workbench's inspector drives, over the same restricted query the
/// page path uses — so a remote Host answers them with the same bounded,
/// validated SQL the local one does.
pub fn sqlite_filters_sorts_and_reads_values_in_bounded_chunks(h: &dyn Host, sb: &dyn Sandbox) {
    use crate::host::sqlite::{SqliteCancel, SqliteCellRead, SqliteValue, VALUE_CHUNK_BYTES};
    let path = h.join(sb.path(), "query.sqlite");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT, payload TEXT);\
                 INSERT INTO items(name, payload) VALUES\
                 ('alpha', 'x'), ('beta', 'y'), ('gamma', 'z'), ('中文', 'w');\
                 INSERT INTO items(name, payload) VALUES ('big', replace(hex(zeroblob(1050000)), '0', 'Q'));",
            )
            .unwrap();
    }
    let cancel = SqliteCancel::default();
    let opened = h.sqlite_open(&path, &cancel).unwrap();
    let mut query = sqlite_query(h, opened.view, "items");
    assert_eq!(query.columns, ["id", "name", "payload"]);

    // The filter is one bound parameter matched against every column: it
    // counts and pages only rows containing the text, case-insensitively.
    query.search = "AMM".into();
    assert_eq!(h.sqlite_count(opened.view, &query, &cancel).unwrap(), 1);
    let page = h.sqlite_page(opened.view, &query, &cancel).unwrap();
    assert_eq!(page.rows.len(), 1);
    assert_eq!(sqlite_text(&page.rows[0][1]).unwrap(), b"gamma");
    query.search = "文".into();
    assert_eq!(h.sqlite_count(opened.view, &query, &cancel).unwrap(), 1);
    query.search.clear();

    // A sort names a column of the projected list, descending or ascending;
    // the deterministic key still breaks ties.
    query.sort = Some((1, true));
    let descending = h.sqlite_page(opened.view, &query, &cancel).unwrap();
    let names: Vec<&[u8]> = descending
        .rows
        .iter()
        .filter_map(|row| sqlite_text(&row[1]))
        .collect();
    assert_eq!(
        names,
        [
            b"\xe4\xb8\xad\xe6\x96\x87".as_slice(),
            b"gamma".as_slice(),
            b"big".as_slice(),
            b"beta".as_slice(),
            b"alpha".as_slice()
        ]
    );
    query.sort = Some((1, false));
    let ascending = h.sqlite_page(opened.view, &query, &cancel).unwrap();
    assert_eq!(sqlite_text(&ascending.rows[0][1]).unwrap(), b"alpha");
    query.sort = None;

    // A value larger than one chunk is read by exact byte offset; the chunks
    // reassemble the stored value and `total` never lies about its length.
    let big = h
        .sqlite_value(
            opened.view,
            &query,
            SqliteCellRead {
                row: 4,
                column: 2,
                offset: 0,
                max_bytes: VALUE_CHUNK_BYTES,
            },
            &cancel,
        )
        .unwrap();
    let SqliteValue::Text { preview, total } = &big else {
        panic!("a TEXT value stayed TEXT: {big:?}");
    };
    assert_eq!(*total, 2_100_000);
    assert_eq!(preview.len() as u64, VALUE_CHUNK_BYTES);
    let tail = h
        .sqlite_value(
            opened.view,
            &query,
            SqliteCellRead {
                row: 4,
                column: 2,
                offset: VALUE_CHUNK_BYTES,
                max_bytes: VALUE_CHUNK_BYTES,
            },
            &cancel,
        )
        .unwrap();
    let SqliteValue::Text {
        preview: rest,
        total: rest_total,
    } = &tail
    else {
        panic!("the second chunk stayed TEXT: {tail:?}");
    };
    assert_eq!(*rest_total, *total);
    assert_eq!(rest.len() as u64, VALUE_CHUNK_BYTES);
    let last_offset = 2 * VALUE_CHUNK_BYTES;
    let last = h
        .sqlite_value(
            opened.view,
            &query,
            SqliteCellRead {
                row: 4,
                column: 2,
                offset: last_offset,
                max_bytes: VALUE_CHUNK_BYTES,
            },
            &cancel,
        )
        .unwrap();
    let SqliteValue::Text {
        preview: last_bytes,
        total: last_total,
    } = &last
    else {
        panic!("the last chunk stayed TEXT: {last:?}");
    };
    assert_eq!(*last_total, *total);
    assert_eq!(last_bytes.len() as u64, total - last_offset);
    assert!(preview.iter().all(|byte| *byte == b'Q'));
    assert!(rest.iter().all(|byte| *byte == b'Q'));
    assert!(last_bytes.iter().all(|byte| *byte == b'Q'));

    // Integers come back whole in one call, whatever the chunk bound says.
    let id = h
        .sqlite_value(
            opened.view,
            &query,
            SqliteCellRead {
                row: 0,
                column: 0,
                offset: 0,
                max_bytes: 4,
            },
            &cancel,
        )
        .unwrap();
    assert!(matches!(id, SqliteValue::Integer { .. }), "{id:?}");
    h.sqlite_close(opened.view);
}

fn platform_shell_spec(unix_cmd: &str, windows_ps: &str) -> super::StdioProcessSpec {
    #[cfg(windows)]
    {
        let _ = unix_cmd;
        super::StdioProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            windows_ps,
        ])
    }
    #[cfg(not(windows))]
    {
        let _ = windows_ps;
        super::StdioProcessSpec::new("sh").args(["-c", unix_cmd])
    }
}

pub fn process_is_alive_for_test(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) checks process existence without sending a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: Win32 OpenProcess + GetExitCodeProcess + CloseHandle on a pid.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut code) != 0;
            CloseHandle(handle);
            ok && code == STILL_ACTIVE as u32
        }
    }
}

pub fn resolve_executable_finds_present_and_missing(h: &dyn Host, _sandbox: &dyn Sandbox) {
    assert!(
        h.supports_lsp_process(),
        "conformance hosts must support lsp-process-v1"
    );

    let known = if cfg!(windows) { "cmd" } else { "sh" };
    let found = h
        .resolve_executable(known)
        .expect("resolve_executable should succeed")
        .unwrap_or_else(|| panic!("expected `{known}` to resolve on PATH"));
    assert!(
        h.exists(&found),
        "resolved path {} must exist on host",
        found.display()
    );

    let missing = h
        .resolve_executable("lyrel-definitely-missing-executable-457")
        .expect("missing executable is Ok(None), not Err");
    assert_eq!(missing, None);

    let empty = h
        .resolve_executable("   ")
        .expect("empty executable name is Ok(None)");
    assert_eq!(empty, None);
}

pub fn stdio_roundtrips_stdin_stdout_stderr_and_exit(h: &dyn Host, sandbox: &dyn Sandbox) {
    let spec = platform_shell_spec(
        "IFS= read -r line; printf 'out:%s:%s\\n' \"$line\" \"$LYREL_STDIO_TEST\"; printf 'err:boom\\n' >&2; exit 7",
        "$line = [Console]::In.ReadLine(); [Console]::Out.Write('out:' + $line + ':' + $env:LYREL_STDIO_TEST + [char]10); [Console]::Error.Write('err:boom' + [char]10); exit 7",
    )
    .cwd(sandbox.path())
    .env("LYREL_STDIO_TEST", "env-ok");

    let handle = h.spawn_stdio(spec).expect("spawn_stdio should succeed");
    assert!(handle.pid().is_some(), "spawned process should report pid");

    handle
        .write_stdin(b"ping-457\n")
        .expect("write_stdin should succeed");
    handle.close_stdin().expect("close_stdin should succeed");

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_code = None;
    let mut saw_exit = false;
    while let Some(event) = handle.recv() {
        match event {
            super::StdioProcessEvent::Stdout(bytes) => stdout.extend_from_slice(&bytes),
            super::StdioProcessEvent::Stderr(bytes) => stderr.extend_from_slice(&bytes),
            super::StdioProcessEvent::Exited { code } => {
                saw_exit = true;
                exit_code = code;
                break;
            }
        }
    }

    assert!(saw_exit, "expected Exited event");
    assert_eq!(exit_code, Some(7));
    let out_str = String::from_utf8_lossy(&stdout);
    let err_str = String::from_utf8_lossy(&stderr);
    assert!(
        out_str.contains("out:ping-457:env-ok"),
        "unexpected stdout: {out_str:?}"
    );
    assert!(
        err_str.contains("err:boom"),
        "unexpected stderr: {err_str:?}"
    );
}

pub fn stdio_into_streams_bridges_io_and_stderr(h: &dyn Host, sandbox: &dyn Sandbox) {
    use std::io::{Read as _, Write as _};
    use std::sync::{Arc, Mutex};

    let spec = platform_shell_spec(
        "IFS= read -r line; printf 'stream:%s\\n' \"$line\"; printf 'stderr-msg\\n' >&2",
        "$line = [Console]::In.ReadLine(); [Console]::Out.Write('stream:' + $line + [char]10); [Console]::Error.Write('stderr-msg' + [char]10)",
    )
    .cwd(sandbox.path());

    let handle = h.spawn_stdio(spec).expect("spawn_stdio should succeed");
    let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stderr_capture = Arc::clone(&stderr_buf);
    let (mut reader, mut writer, _guard) = handle.into_streams(move |bytes| {
        stderr_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(&bytes);
    });

    writer.write_all(b"hello-lsp\n").unwrap();
    writer.flush().unwrap();
    drop(writer);

    let mut out = String::new();
    reader.read_to_string(&mut out).unwrap();
    assert!(
        out.contains("stream:hello-lsp"),
        "unexpected stdout from into_streams: {out:?}"
    );

    let err =
        String::from_utf8_lossy(&stderr_buf.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
    assert!(
        err.contains("stderr-msg"),
        "unexpected stderr from into_streams: {err:?}"
    );
}

pub fn stdio_backpressure_does_not_starve_rpc(h: &dyn Host, sandbox: &dyn Sandbox) {
    // Emit ~1 MiB of stdout (4x the 256 KiB remote flow-control window) so
    // backpressure engages on the server and multiple StdioCredit refills are
    // exercised while concurrent file RPCs share the same Host/control link.
    let target_bytes: usize = 1024 * 1024;
    let probe_file = h.join(sandbox.path(), "rpc-probe.txt");
    write(h, &probe_file, "rpc-alive");

    let spec = platform_shell_spec(
        "dd if=/dev/zero bs=4096 count=256 2>/dev/null | tr '\\0' 'A'",
        "$chunk = 'A' * 4096; for ($i = 0; $i -lt 256; $i++) { [Console]::Out.Write($chunk) }",
    )
    .cwd(sandbox.path());

    let handle = h.spawn_stdio(spec).expect("spawn_stdio should succeed");

    // Pause reading briefly so the child fills the initial backpressure window,
    // then verify concurrent stat + read_file RPCs complete quickly.
    std::thread::sleep(Duration::from_millis(80));
    let started = Instant::now();
    for _ in 0..8 {
        let meta = h
            .stat(&probe_file)
            .expect("stat must not starve under heavy stdio output");
        assert_eq!(meta.len, 9);
        let bytes = h
            .read_file(&probe_file, 1024)
            .expect("read_file must not starve under heavy stdio output");
        assert_eq!(bytes, b"rpc-alive");
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "concurrent file RPCs took too long under stdio load: {:?}",
        started.elapsed()
    );

    // Now drain the entire 1 MiB stream and verify zero byte loss.
    let mut total = 0usize;
    let mut saw_exit = false;
    while let Some(event) = handle.recv() {
        match event {
            super::StdioProcessEvent::Stdout(bytes) => {
                assert!(
                    bytes.iter().all(|&b| b == b'A'),
                    "corrupted byte in high-volume stdio stream"
                );
                total += bytes.len();
            }
            super::StdioProcessEvent::Stderr(_) => {}
            super::StdioProcessEvent::Exited { code } => {
                assert_eq!(code, Some(0));
                saw_exit = true;
                break;
            }
        }
    }
    assert!(saw_exit, "expected Exited after high-volume stream");
    assert_eq!(
        total, target_bytes,
        "expected full {target_bytes} bytes with credit refills, got {total}"
    );
}

pub fn stdio_close_terminates_and_reaps_child(h: &dyn Host, sandbox: &dyn Sandbox) {
    let spec = platform_shell_spec("sleep 30", "Start-Sleep -Seconds 30").cwd(sandbox.path());
    let handle = h.spawn_stdio(spec).expect("spawn_stdio should succeed");
    let pid = handle.pid().expect("spawned sleeper should report pid");

    handle.close().expect("explicit close should succeed");

    let deadline = Instant::now() + Duration::from_secs(3);
    while process_is_alive_for_test(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !process_is_alive_for_test(pid),
        "child process {pid} survived explicit close()"
    );
}

#[cfg(test)]
mod tests {
    use super::CASES;

    #[test]
    fn every_case_is_registered() {
        let src = include_str!("conformance.rs");
        let defined: Vec<&str> = src
            .lines()
            .filter_map(|l| l.strip_prefix("pub fn "))
            .filter(|l| l.contains("&dyn Sandbox"))
            .filter_map(|l| l.split('(').next())
            .collect();

        let registered: Vec<&str> = CASES.iter().map(|(n, _)| *n).collect();
        for name in &defined {
            assert!(
                registered.contains(name),
                "case `{name}` is defined but missing from for_each_host_case!"
            );
        }
        for name in &registered {
            assert!(
                defined.contains(name),
                "case `{name}` is registered but has no `pub fn`"
            );
        }
        assert_eq!(defined.len(), registered.len(), "duplicate registration");
        assert!(
            defined.len() >= 71,
            "the suite lost cases: {}",
            defined.len()
        );
    }
}
