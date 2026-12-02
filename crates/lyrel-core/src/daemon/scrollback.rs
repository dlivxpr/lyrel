//! What a pane looked like, kept where the daemon's own death cannot reach it.
//!
//! The replay ring already holds every pane's recent output so a reattaching
//! client can be shown the screen it left. It holds it in this process, which
//! makes it exactly as durable as this process: a crash, a `kill -9`, or a
//! reboot takes the panes and their scrollback together, and the window comes
//! back to a row of blank shells with no trace of what was in them.
//!
//! The planned upgrade path does not lose anything — see `daemon::handoff`,
//! which carries the live ptys and their rings into the new binary without the
//! shells ever noticing. This module is for the paths a handoff cannot cover,
//! where the process does not get to run any code on its way out. It cannot
//! keep the *processes*; nothing written to a file can. It keeps the picture.
//!
//! Consequences of that being the goal:
//!
//! - **The snapshot is periodic, not write-through.** Every pty byte reaching
//!   the disk would be an enormous amount of write amplification to buy a few
//!   seconds of freshness at the tail of a crash. The writer runs on a timer
//!   and skips panes whose ring has not changed.
//! - **It is capped far below the ring.** [`SNAPSHOT_CAP`] keeps what fills a
//!   screen or two, not the ring's whole 8 MiB. The value of scrollback decays
//!   steeply with distance from the bottom, and every byte here is a byte of
//!   someone's terminal sitting on disk.
//! - **It is not asked for.** These bytes include whatever was echoed into the
//!   pane: tokens, `env` output, an agent's transcript. In memory they die
//!   with the daemon; on disk they outlive it, which is the whole point and
//!   also the whole risk. It was a setting once, defaulting to off. That was
//!   wrong about *when* the choice gets made: the moment anyone learns they
//!   wanted this is the moment a daemon has already died, and by then the
//!   switch could only be flipped for next time. A feature that exists to
//!   survive an unscheduled event cannot be opt-in. So the cost is paid for
//!   everyone, and the two bullets below are what keep it small.
//! - **It is dropped as soon as it is meaningless.** A pane that is closed, or
//!   that no workspace refers to any more, has its file removed. Retention is
//!   by relevance, not by calendar: a snapshot of a pane nobody will reopen is
//!   not worth keeping for a month, or for an hour.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::daemon::protocol::WinSize;

/// How much of a pane's ring reaches the disk, per pane.
///
/// A screenful of dense output is on the order of 20 KiB once escape sequences
/// are counted, so this is "the last several screens" rather than "everything".
/// The in-memory ring stays at its own, much larger, cap: this bound is about
/// what is worth persisting, not what is worth keeping while running.
pub const SNAPSHOT_CAP: usize = 256 * 1024;

/// How often the writer looks for panes whose ring has moved.
pub const SNAPSHOT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

const MAGIC: &[u8; 9] = b"LYRELSB\x01\x00";
const STAGING_NONCE_LEN: usize = 16;

/// One geometry-homogeneous run of pane output, the unit the replay ring is
/// segmented into: replaying a segment means telling the client the size those
/// bytes were written at, then handing it the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub size: WinSize,
    pub bytes: Vec<u8>,
}

/// Drop bytes from the oldest segments until the total fits `cap`.
///
/// Trimming from the front is what makes a truncated snapshot still make sense:
/// terminal output is only interpretable forwards, so the tail can stand on its
/// own in a way the head cannot. A partially eaten segment keeps its geometry —
/// the bytes that remain were still written at that size.
pub fn trim_to(segments: &mut Vec<Segment>, cap: usize) {
    let total: usize = segments.iter().map(|s| s.bytes.len()).sum();
    let mut over = total.saturating_sub(cap);
    while over > 0 {
        let Some(head) = segments.first_mut() else {
            return;
        };
        let drop = over.min(head.bytes.len());
        head.bytes.drain(..drop);
        over -= drop;
        if !head.bytes.is_empty() {
            continue;
        }
        // The last segment is kept even when it is empty: the ring this feeds
        // back into is defined by always having a tail to append to.
        if segments.len() == 1 {
            return;
        }
        segments.remove(0);
    }
}

const GLYPH_APC_OPEN: &[u8] = b"\x1b_25a1";

/// Drop complete Glyph Protocol APCs before persisted bytes outlive the pane.
/// A persisted definition would be state a replacement shell never accepted,
/// and the protocol's bodies are invisible text. A body split at a segment
/// boundary is not a complete definition and is left alone; replay never
/// derives glyphs from historical bytes either.
fn without_glyph_bodies(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut keep = 0usize;
    let mut search = 0usize;
    let mut out: Option<Vec<u8>> = None;
    while search + GLYPH_APC_OPEN.len() <= bytes.len() {
        let Some(found) = memchr::memmem::find(&bytes[search..], GLYPH_APC_OPEN) else {
            break;
        };
        let start = search + found;
        let body = start + GLYPH_APC_OPEN.len();
        let limit = bytes
            .len()
            .min(body.saturating_add(crate::core::glyph_protocol::MAX_APC_BODY));
        let mut at = body;
        let mut end = None;
        let mut aborted = false;
        while at < limit {
            match bytes[at] {
                0x18 | 0x1a => {
                    aborted = true;
                    break;
                }
                0x1b if bytes.get(at + 1) == Some(&b'\\') => {
                    end = Some(at + 2);
                    break;
                }
                _ => at += 1,
            }
        }
        if aborted {
            search = at + 1;
            continue;
        }
        let Some(end) = end else {
            search = body;
            continue;
        };
        let out = out.get_or_insert_with(|| Vec::with_capacity(bytes.len()));
        out.extend_from_slice(&bytes[keep..start]);
        keep = end;
        search = end;
    }
    let mut out = out?;
    out.extend_from_slice(&bytes[keep..]);
    Some(out)
}

pub fn encode(segments: &[Segment], title: Option<&str>) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        MAGIC.len() + 4 + segments.iter().map(|s| s.bytes.len() + 12).sum::<usize>(),
    );
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(segments.len() as u32).to_le_bytes());
    for seg in segments {
        let filtered = without_glyph_bodies(&seg.bytes);
        let bytes = filtered.as_deref().unwrap_or(&seg.bytes);
        out.extend_from_slice(&seg.size.cols.to_le_bytes());
        out.extend_from_slice(&seg.size.rows.to_le_bytes());
        out.extend_from_slice(&seg.size.cell_w.to_le_bytes());
        out.extend_from_slice(&seg.size.cell_h.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    // Trailing, so a file with no title is byte-identical to the old format:
    // the old reader stopped after the segments and never checked for a tail,
    // which is also what lets it skip a tail it does not know about.
    if let Some(title) = title {
        out.extend_from_slice(&(title.len() as u32).to_le_bytes());
        out.extend_from_slice(title.as_bytes());
    }
    out
}

/// `None` for anything that is not a snapshot this build wrote.
///
/// A truncated file is the ordinary failure here — the writer renames into
/// place, but a filesystem that reordered the rename against the data, or a
/// half-written file from an older scheme, both land as a short read. There is
/// nothing to salvage and nothing at stake in refusing: the pane comes back
/// blank, which is what it did before this module existed.
pub fn decode(raw: &[u8]) -> Option<(Vec<Segment>, Option<String>)> {
    let mut cur = raw.strip_prefix(MAGIC.as_slice())?;
    let count = u32::from_le_bytes(take(&mut cur, 4)?.try_into().ok()?) as usize;
    let mut segments = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let cols = u16::from_le_bytes(take(&mut cur, 2)?.try_into().ok()?);
        let rows = u16::from_le_bytes(take(&mut cur, 2)?.try_into().ok()?);
        let cell_w = u16::from_le_bytes(take(&mut cur, 2)?.try_into().ok()?);
        let cell_h = u16::from_le_bytes(take(&mut cur, 2)?.try_into().ok()?);
        let len = u32::from_le_bytes(take(&mut cur, 4)?.try_into().ok()?) as usize;
        let mut bytes = take(&mut cur, len)?.to_vec();
        if let Some(filtered) = without_glyph_bodies(&bytes) {
            bytes = filtered;
        }
        segments.push(Segment {
            size: WinSize {
                cols,
                rows,
                cell_w,
                cell_h,
            },
            bytes,
        });
    }
    // A file from before titles were stored ends here; a damaged tail costs
    // only the title, never the screen.
    let title = (|| {
        let len = u32::from_le_bytes(take(&mut cur, 4)?.try_into().ok()?) as usize;
        String::from_utf8(take(&mut cur, len)?.to_vec()).ok()
    })();
    Some((segments, title))
}

fn take<'a>(cur: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if cur.len() < n {
        return None;
    }
    let (head, rest) = cur.split_at(n);
    *cur = rest;
    Some(head)
}

fn dir() -> Option<PathBuf> {
    crate::core::config::config_path("scrollback")
}

fn path_for(pane_id: u64) -> Option<PathBuf> {
    Some(dir()?.join(format!("{pane_id}.bin")))
}

/// Write one pane's snapshot, replacing whatever was there.
///
/// Renamed into place so a reader never sees a half-written file, and mode 0600
/// from creation rather than after the fact — a window in which someone else's
/// terminal output is world-readable is not one worth leaving open.
pub fn save(pane_id: u64, segments: &[Segment], title: Option<&str>) -> std::io::Result<()> {
    let path = path_for(pane_id).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "scrollback directory is unavailable",
        )
    })?;
    save_to(&path, pane_id, segments, title)
}

fn save_to(
    path: &Path,
    pane_id: u64,
    segments: &[Segment],
    title: Option<&str>,
) -> std::io::Result<()> {
    let parent = path.parent().expect("a snapshot path is under scrollback/");
    std::fs::create_dir_all(parent)?;
    let staged = stage_snapshot(parent, pane_id, &encode(segments, title))?;
    staged.persist(path).map_err(|err| err.error)?;
    Ok(())
}

fn stage_snapshot(
    dir: &Path,
    pane_id: u64,
    bytes: &[u8],
) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write as _;

    // A name belongs to one write. A subsequent writer (even with a reused
    // PID) cannot publish through a path a sweep has marked for deletion.
    let mut staged = tempfile::Builder::new()
        .prefix(&format!("{pane_id}.{}.", std::process::id()))
        .rand_bytes(STAGING_NONCE_LEN)
        .suffix(".tmp")
        .tempfile_in(dir)?;
    staged.write_all(bytes)?;
    Ok(staged)
}

fn canonical_decimal<T: std::str::FromStr>(input: &str) -> Option<T> {
    if !input.as_bytes().iter().all(u8::is_ascii_digit)
        || (input.len() > 1 && input.starts_with('0'))
    {
        return None;
    }
    input.parse().ok()
}

fn staging_writer(name: &str) -> Option<u32> {
    let (pane, writer) = name.strip_suffix(".tmp")?.split_once('.')?;
    canonical_decimal::<u64>(pane)?;
    // Older builds used just <pane>.<pid>.tmp. Accept both exact formats.
    let pid = if let Some((pid, nonce)) = writer.split_once('.') {
        if nonce.len() != STAGING_NONCE_LEN
            || !nonce.as_bytes().iter().all(u8::is_ascii_alphanumeric)
        {
            return None;
        }
        pid
    } else {
        writer
    };
    canonical_decimal(pid).filter(|&pid| pid != 0)
}

#[cfg(unix)]
fn writer_retired(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: the PID is positive. Signal zero checks existence without
    // sending a signal. Permission failures leave the stage in place.
    let missing = unsafe { libc::kill(pid, 0) == -1 };
    missing && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(windows)]
fn writer_retired(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    // SAFETY: the handle is used only for a nonblocking wait and closed once.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            // A nonzero PID has no process. Access denied is inconclusive.
            return std::io::Error::last_os_error().raw_os_error()
                == Some(ERROR_INVALID_PARAMETER as i32);
        }
        let retired = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
        CloseHandle(process);
        retired
    }
}

#[cfg(not(any(unix, windows)))]
fn writer_retired(_: u32) -> bool {
    false
}

pub fn load(pane_id: u64) -> Option<(Vec<Segment>, Option<String>)> {
    let raw = std::fs::read(path_for(pane_id)?).ok()?;
    match decode(&raw) {
        Some(snapshot) => Some(snapshot),
        None => {
            log::debug!("pane {pane_id}'s stored scrollback is not readable by this build");
            None
        }
    }
}

/// Keep the accepted pane's original screen available under the successor's
/// ID before the tree forgets the predecessor. Snapshots are replaced by
/// rename, so later writes to either ID do not change the other copy.
pub(crate) fn retain_for_successor(predecessor: u64, successor: u64) -> std::io::Result<()> {
    let (Some(from), Some(to)) = (path_for(predecessor), path_for(successor)) else {
        return Ok(());
    };
    match std::fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub fn forget(pane_id: u64) {
    if let Some(path) = path_for(pane_id) {
        let _ = std::fs::remove_file(path);
    }
}

/// Drop snapshots no pane can restore and staging copies whose writer retired.
///
/// The set of pane ids protects published snapshots. A stage is never a
/// restorable snapshot, and may be removed only once its writer has exited.
pub fn sweep(keep: &HashSet<u64>) {
    let Some(dir) = dir() else {
        return;
    };
    sweep_in(&dir, keep);
}

fn sweep_in(dir: &Path, keep: &HashSet<u64>) {
    // A linked scrollback directory can point at another instance.
    if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let remove = match name.strip_suffix(".bin").and_then(canonical_decimal) {
            Some(id) => !keep.contains(&id),
            None => staging_writer(name).is_some_and(writer_retired),
        };
        if remove && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(cols: u16, rows: u16) -> WinSize {
        WinSize {
            cols,
            rows,
            cell_w: 8,
            cell_h: 17,
        }
    }

    fn seg(cols: u16, bytes: &[u8]) -> Segment {
        Segment {
            size: size(cols, 24),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn segments_survive_the_round_trip_with_their_geometry() {
        let segments = vec![seg(80, b"before the resize"), seg(120, b"after it")];
        let decoded = decode(&encode(&segments, None))
            .map(|(s, _)| s)
            .expect("what we wrote is readable");
        assert_eq!(
            decoded, segments,
            "a replayed snapshot has to say which size each run of bytes was written at, \
             or the client rewraps old output to the current width"
        );
    }

    #[test]
    fn a_truncated_or_foreign_file_decodes_to_nothing() {
        let raw = encode(&[seg(80, b"hello")], None);
        assert!(
            decode(&raw[..raw.len() - 2]).is_none(),
            "a short read must not be mistaken for a shorter snapshot"
        );
        assert!(decode(b"").is_none(), "an empty file is not a snapshot");
        assert!(
            decode(b"PLAIN TEXT, NOT OURS").is_none(),
            "only files this scheme wrote are read back"
        );
    }

    #[test]
    fn trimming_keeps_the_tail_and_the_geometry_of_what_it_keeps() {
        let mut segments = vec![seg(80, b"0123456789"), seg(120, b"abcdefghij")];
        trim_to(&mut segments, 12);
        let kept: Vec<u8> = segments.iter().flat_map(|s| s.bytes.clone()).collect();
        assert_eq!(
            kept, b"89abcdefghij",
            "terminal output only reads forwards, so a cap has to eat the head"
        );
        assert_eq!(
            segments[0].size,
            size(80, 24),
            "the bytes left in a partly eaten segment were still written at its size"
        );
    }

    #[test]
    fn trimming_below_one_segment_still_leaves_something_to_replay() {
        let mut segments = vec![seg(80, b"0123456789")];
        trim_to(&mut segments, 0);
        assert_eq!(
            segments.len(),
            1,
            "the ring always has a tail; so does this"
        );
        assert!(segments[0].bytes.is_empty());
    }

    /// The same shared temp directory every other module's tests pin, by the
    /// same name: the override is a process-wide `OnceLock`, so the first
    /// caller decides for all of them and agreeing on the path is what keeps
    /// that harmless.
    fn pin_config_dir() {
        let dir = std::env::temp_dir().join(format!("lyrel-covtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        crate::core::config::set_config_dir(dir);
    }

    #[test]
    fn a_stored_screen_comes_back_and_can_be_dropped() {
        pin_config_dir();
        let pane = 90_001;
        save(pane, &[seg(80, b"what the pane had on it")], None).unwrap();
        assert_eq!(
            load(pane)
                .map(|(s, _)| s)
                .expect("a saved screen is readable"),
            vec![seg(80, b"what the pane had on it")],
        );
        forget(pane);
        assert!(
            load(pane).is_none(),
            "a pane the user closed leaves nothing behind to restore"
        );
    }

    #[test]
    fn saving_twice_replaces_rather_than_appends() {
        pin_config_dir();
        let pane = 90_002;
        save(pane, &[seg(80, b"first")], None).unwrap();
        save(pane, &[seg(80, b"second")], None).unwrap();
        assert_eq!(
            load(pane).map(|(s, _)| s).expect("still readable"),
            vec![seg(80, b"second")],
            "each write is the pane's current screen, not another slice of history"
        );
        forget(pane);
    }

    /// In a directory of its own: a sweep of the shared one deletes every
    /// other test's snapshot mid-test, which is how `saving_twice_…` flaked.
    #[test]
    fn the_sweep_keeps_only_panes_something_can_still_ask_for() {
        let dir = std::env::temp_dir().join(format!("lyrel-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (kept, dropped) = (90_003, 90_004);
        for id in [kept, dropped] {
            std::fs::write(
                dir.join(format!("{id}.bin")),
                encode(&[seg(80, b"x")], None),
            )
            .unwrap();
        }
        sweep_in(&dir, &HashSet::from([kept]));
        let left = |id: u64| dir.join(format!("{id}.bin")).exists();
        assert!(left(kept), "a pane a tree still names is restorable");
        assert!(
            !left(dropped),
            "nobody can ask to restore a pane no tree refers to, so its output must not sit on disk"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn the_sweep_reclaims_only_abandoned_staging_files() {
        use std::io::{BufRead as _, BufReader, Read as _};
        use std::process::{Command, Stdio};

        const WRITER_DIR: &str = "LYREL_TEST_SCROLLBACK_WRITER_DIR";
        const PANE: u64 = 90_006;
        const READY: &str = "lyrel-scrollback-staged";
        let output = encode(&[seg(80, b"synthetic staged output")], None);

        if let Some(dir) = std::env::var_os(WRITER_DIR) {
            let dir = PathBuf::from(dir);
            let legacy = dir.join(format!("{PANE}.{}.tmp", std::process::id()));
            std::fs::write(legacy, &output).unwrap();
            let staged = stage_snapshot(&dir, PANE, &output).unwrap();
            let name = staged.path().file_name().unwrap().to_str().unwrap();
            println!("{READY} {name}");
            // Hold the writer between staging and publication until the parent ends it.
            let _ = std::io::stdin().read(&mut [0]);
            drop(staged);
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("instance/scrollback");
        let other_dir = root.path().join("other-instance/scrollback");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        let spawn_writer = || {
            let mut writer = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env(WRITER_DIR, &dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let release = writer.stdin.take().unwrap();
            let marker = format!("{READY} ");
            let mut messages = BufReader::new(writer.stdout.take().unwrap());
            let staged_name = messages
                .by_ref()
                .lines()
                .map_while(Result::ok)
                .find_map(|line| line.split_once(&marker).map(|(_, name)| name.to_owned()))
                .expect("the child must finish staging before the sweep");
            let legacy = dir.join(format!("{PANE}.{}.tmp", writer.id()));
            (writer, release, messages, [dir.join(staged_name), legacy])
        };
        let (mut writer, _release_on_unwind, _writer_output, retired) = spawn_writer();
        let (mut active_writer, release_active, _active_output, active) = spawn_writer();
        let other_staging = other_dir.join(retired[0].file_name().unwrap());
        std::fs::write(&other_staging, &output).unwrap();
        let unknown = dir.join(format!("0{PANE}.{}.tmp", writer.id()));
        std::fs::write(&unknown, b"unrelated").unwrap();
        let final_path = dir.join(format!("{PANE}.bin"));
        let screen = vec![seg(80, b"previous published screen")];
        std::fs::write(&final_path, encode(&screen, None)).unwrap();
        let keep = HashSet::from([PANE]);

        sweep_in(&dir, &keep);
        for staged in retired.iter().chain(&active) {
            assert_eq!(std::fs::read(staged).unwrap(), output);
        }

        writer.kill().unwrap();
        assert!(!writer.wait().unwrap().success());
        assert!(retired.iter().all(|path| path.is_file()), "no publication");
        for _ in 0..2 {
            sweep_in(&dir, &keep);
            for staged in &retired {
                assert!(!staged.exists(), "a retired writer leaves no staged copy");
            }
            for staged in &active {
                assert_eq!(std::fs::read(staged).unwrap(), output);
            }
            assert_eq!(std::fs::read(&other_staging).unwrap(), output);
            assert_eq!(std::fs::read(&unknown).unwrap(), b"unrelated");
            assert_eq!(
                decode(&std::fs::read(&final_path).unwrap()),
                Some((screen.clone(), None))
            );
        }
        drop(release_active);
        assert!(active_writer.wait().unwrap().success());
    }

    #[cfg(unix)]
    #[test]
    fn a_stored_screen_is_not_readable_by_anyone_else() {
        use std::os::unix::fs::PermissionsExt as _;
        pin_config_dir();
        let pane = 90_005;
        save(pane, &[seg(80, b"a token someone echoed")], None).unwrap();
        let mode = std::fs::metadata(path_for(pane).expect("a path under the config dir"))
            .expect("the file exists")
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o077,
            0,
            "this file is a copy of someone's terminal; group and other get nothing"
        );
        forget(pane);
    }

    #[test]
    fn save_returns_error_when_target_cannot_be_replaced() {
        let dir = tempfile::TempDir::new().unwrap();
        let blocker = dir.path().join("42.bin");
        std::fs::create_dir(&blocker).unwrap();

        let err = save_to(&blocker, 42, &[seg(80, b"kept")], Some("shell"))
            .expect_err("persisting over a directory must surface the I/O error");
        assert!(
            !err.to_string().is_empty(),
            "error must carry a concrete reason"
        );

        std::fs::remove_dir(&blocker).unwrap();
        save_to(&blocker, 42, &[seg(80, b"kept")], Some("shell"))
            .expect("clearing the fault allows the snapshot write to succeed");
        let (decoded, title) = decode(&std::fs::read(&blocker).unwrap()).unwrap();
        assert_eq!(decoded, vec![seg(80, b"kept")]);
        assert_eq!(title.as_deref(), Some("shell"));
    }

    #[test]
    fn the_title_rides_the_snapshot() {
        let segments = vec![seg(80, b"a screenful")];
        let (decoded, title) = decode(&encode(&segments, Some("✳ fixing the switcher")))
            .expect("what we wrote is readable");
        assert_eq!(decoded, segments);
        assert_eq!(
            title.as_deref(),
            Some("✳ fixing the switcher"),
            "the OSC bytes that set the title were trimmed out of the ring long ago; \
             the snapshot has to carry the title itself or a restored pane comes back \
             under the default name"
        );
    }

    #[test]
    fn a_snapshot_without_a_title_still_decodes() {
        // A file written before titles were stored ends right after its
        // segments; it must read back whole, just untitled.
        let segments = vec![seg(80, b"an old file")];
        let (decoded, title) = decode(&encode(&segments, None)).expect("still a valid snapshot");
        assert_eq!(decoded, segments);
        assert_eq!(title, None);
    }

    #[test]
    fn an_empty_snapshot_round_trips() {
        assert_eq!(
            decode(&encode(&[], None))
                .map(|(s, _)| s)
                .expect("still a valid snapshot"),
            Vec::new(),
            "a pane that has printed nothing is not a corrupt file"
        );
    }
}
