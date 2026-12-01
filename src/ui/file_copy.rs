//! Copying dropped files into a directory of the Files panel's tree.
//!
//! The panel has always been a drag *source* — a row can be dragged into a
//! terminal to insert its path. This is the other direction: whatever the
//! desktop (or another row) drops on the tree gets copied into the directory
//! under the cursor.
//!
//! Everything here runs on a `HostOps` worker thread, never on the UI thread,
//! and the destination is reached through the [`Host`] the tree is listing —
//! which is this machine for a local workspace and the far end of a control
//! connection for a remote one. Desktop drops use the local source Host;
//! clipboard copies retain the source Host instead of reinterpreting its paths.

use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use lyrel_core::host::transfer::{CancelToken, Cancelled, SEGMENT_BYTES};
use lyrel_ui_base::host_ops::Host;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

/// Live progress snapshot reported during streaming uploads and downloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TransferProgress {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub current: String,
}

struct TransferTracker<'a> {
    bytes_done: u64,
    bytes_total: u64,
    cancel: &'a CancelToken,
    progress: &'a mut dyn FnMut(TransferProgress),
}

impl<'a> TransferTracker<'a> {
    fn check_cancel(&self) -> io::Result<()> {
        self.cancel.check().map_err(Cancelled::into_io)
    }

    fn advance(&mut self, delta: u64, current: &str) {
        self.bytes_done = self.bytes_done.saturating_add(delta);
        if self.bytes_done > self.bytes_total {
            self.bytes_total = self.bytes_done;
        }
        (self.progress)(TransferProgress {
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
            current: current.to_string(),
        });
    }
}

/// How deep a dropped folder is followed before the copy gives up.
///
/// `metadata` follows symlinks, which is what makes a dropped alias copy the
/// thing it points at rather than a broken link — and what makes a link back
/// up its own tree an infinite walk. This is the floor that walk stops on.
const MAX_DEPTH: usize = 64;

/// Ceiling on one file copied to a host that is not this machine.
///
/// `write_file` puts the whole file in a single control frame, alongside the
/// JSON naming the path, and the frame as a whole has to fit in `MAX_FRAME`.
/// The megabyte of slack is for that JSON and the framing around it.
pub(crate) const REMOTE_FILE_MAX: u64 = (crate::daemon::protocol::MAX_FRAME - 1024 * 1024) as u64;

/// How many working names beside a destination are tried before a replacement
/// gives up.
///
/// The first choice is normally free. It is not free when a copy was killed
/// outright and left its half-written tree behind, and — the reason these are
/// probed rather than cleared out of the way — it is not free when the name
/// happens to belong to a file of somebody's own.
const WORKING_NAME_TRIES: usize = 16;

/// What one drop did, in the terms the panel has to answer in: rows to
/// refresh, names to ask about, failures to report.
#[derive(Default)]
pub(crate) struct DropReport {
    pub copied: Vec<String>,
    /// Names that already exist in the destination. Non-empty only when the
    /// caller asked without `overwrite`, and then nothing at all was written —
    /// the answer to "replace?" governs every name in the drop, so a half-done
    /// copy would have to be undone to honour a "no".
    pub conflicts: Vec<String>,
    pub errors: Vec<(String, io::Error)>,
}

impl DropReport {
    fn fail(&mut self, name: &str, message: String) {
        self.errors
            .push((name.to_string(), io::Error::other(message)));
    }
}

/// Copy `sources` into `dir` on `host`.
///
/// Two passes: name and vet every source first, then write. That is what lets
/// the panel ask about name collisions before anything has been overwritten.
#[cfg(test)]
pub(crate) fn copy_into_dir(
    host: &dyn Host,
    sources: &[PathBuf],
    dir: &Path,
    overwrite: bool,
) -> DropReport {
    let local = lyrel_core::host::local::shared();
    copy_between_hosts(local.as_ref(), host, sources, dir, overwrite)
}

#[cfg(test)]
pub(crate) fn copy_between_hosts(
    source: &dyn Host,
    host: &dyn Host,
    sources: &[PathBuf],
    dir: &Path,
    overwrite: bool,
) -> DropReport {
    copy_between_hosts_streaming(
        source,
        host,
        sources,
        dir,
        overwrite,
        &CancelToken::default(),
        &mut |_| {},
    )
}

pub(crate) fn copy_between_hosts_streaming(
    source: &dyn Host,
    host: &dyn Host,
    sources: &[PathBuf],
    dir: &Path,
    overwrite: bool,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(TransferProgress),
) -> DropReport {
    let mut report = DropReport::default();
    let mut planned: Vec<(PathBuf, PathBuf, String)> = Vec::new();

    let src_sep = source.separator();
    for src in sources {
        let Some(name) = lyrel_core::host::path::file_name(src, src_sep) else {
            // A root directory, or a path ending in `..`: nothing to name the
            // copy after.
            continue;
        };
        // A row dropped back where it already is: on the folder holding it, or
        // — since every row is both a drag source and a drop target — on
        // itself, which is where an abandoned drag lands. Both are misses, and
        // a miss is not worth a notification.
        let same_parent =
            lyrel_core::host::path::parent(src, src_sep).is_some_and(|parent| parent == dir);
        if source.id() == host.id() && (same_parent || dir == src) {
            continue;
        }
        if source.id() == host.id()
            && lyrel_core::host::path::strip_prefix_slash(dir, src, src_sep).is_some()
        {
            report.fail(&name, t(L10nKey::FileDropIntoItself).to_string());
            continue;
        }
        // Resolve source existence on its own Host, never on the UI machine.
        if !source.exists(src) {
            report.fail(&name, t(L10nKey::FileDropNotHere).to_string());
            continue;
        }
        let dest = host.join(dir, &name);
        // Two sources of one drop can carry the same name: `~/a/notes.md` and
        // `~/b/notes.md` dragged in together. Nothing in the destination
        // objects to either of them, so neither is a conflict — they collide
        // with each other, and the second would be written straight over the
        // first with the panel reporting both as copied. One name is one file:
        // the first claim on it stands, and the rest are refused out loud
        // rather than allowed to eat it.
        if planned.iter().any(|(_, taken, _)| *taken == dest) {
            report.fail(&name, t(L10nKey::FileDropNameTaken).to_string());
            continue;
        }
        // Only ever on the pass that asks. `conflicts` is what re-opens the
        // "replace?" dialog, so filling it on the pass that carries the answer
        // asks the same question a second time — and because the panel reports
        // conflicts *or* errors and never both, it also swallows every error
        // that pass produced, including a replacement that failed.
        if !overwrite && host.exists(&dest) {
            report.conflicts.push(name.clone());
        }
        planned.push((src.clone(), dest, name));
    }

    if !overwrite && !report.conflicts.is_empty() {
        return report;
    }

    let bytes_total = if source.id() != host.id() {
        planned
            .iter()
            .map(|(src, _, _)| measure_tree_bytes(source, src, 0))
            .fold(0u64, u64::saturating_add)
    } else {
        0
    };
    let mut tracker = TransferTracker {
        bytes_done: 0,
        bytes_total,
        cancel,
        progress,
    };

    for (src, dest, name) in planned {
        if let Err(e) = tracker.check_cancel() {
            report.errors.push((name, e));
            break;
        }
        // Replace rather than merge: a folder dropped onto a folder of the
        // same name should end up as what was dropped, not as the union of the
        // two, which is what writing into it one file at a time would leave.
        //
        // What is already there is not cleared away to make room, though. A
        // copy can fail halfway — a full disk, a control connection that drops
        // mid-tree — and clearing the way first is what turns that into a
        // destination holding neither the old thing nor a whole new one. The
        // copy lands beside it instead, and only takes its place once it is
        // whole.
        let done = match host.exists(&dest) {
            true => copy_over(source, host, &src, dir, &dest, &name, &mut tracker),
            false => copy_tree(source, host, &src, &dest, 0, &mut tracker),
        };
        match done {
            Ok(()) => report.copied.push(name),
            Err(e) => {
                let interrupted = e.kind() == io::ErrorKind::Interrupted;
                report.errors.push((name, e));
                if interrupted {
                    break;
                }
            }
        }
    }
    report
}

fn measure_tree_bytes(source: &dyn Host, src: &Path, depth: usize) -> u64 {
    if depth > MAX_DEPTH {
        return 0;
    }
    let Ok(meta) = source.stat(src) else {
        return 0;
    };
    if !meta.is_dir {
        return meta.len;
    }
    let mut sum = 0u64;
    if source.id().is_local() {
        if let Ok(entries) = std::fs::read_dir(src) {
            for entry in entries.flatten() {
                sum = sum.saturating_add(measure_tree_bytes(source, &entry.path(), depth + 1));
            }
        }
    } else if let Ok(entries) = source.read_dir(src, None) {
        for entry in entries {
            let child = source.join(src, &entry.name);
            sum = sum.saturating_add(measure_tree_bytes(source, &child, depth + 1));
        }
    }
    sum
}

/// Copy `src` onto a `dest` that is already there, without `dest` ever being
/// the thing that is missing.
///
/// Three steps, and what was there survives all of them: the copy lands on a
/// working name beside it, the old thing is moved aside rather than removed,
/// and a rename — one metadata operation, not a tree walk — puts the new copy
/// in its place. A failure anywhere puts the old thing back, and in the one
/// case where even that fails it is still on disk under the name it was moved
/// to — which the panel is told, so it is a name somebody can find rather than
/// one they have to go looking for.
fn copy_over(
    source: &dyn Host,
    host: &dyn Host,
    src: &Path,
    dir: &Path,
    dest: &Path,
    name: &str,
    tracker: &mut TransferTracker<'_>,
) -> io::Result<()> {
    let (staged, _) = free_name_beside(host, dir, "partial", name)?;
    if let Err(e) = copy_tree(source, host, src, &staged, 0, tracker) {
        let _ = host.remove(&staged, true);
        return Err(e);
    }
    let (aside, aside_name) = match free_name_beside(host, dir, "replaced", name) {
        Ok(aside) => aside,
        Err(e) => {
            let _ = host.remove(&staged, true);
            return Err(e);
        }
    };
    if let Err(e) = host.rename(dest, &aside) {
        let _ = host.remove(&staged, true);
        return Err(e);
    }
    if let Err(e) = host.rename(&staged, dest) {
        let _ = host.remove(&staged, true);
        if let Err(back) = host.rename(&aside, dest) {
            // Both renames are one control round trip each on a remote host, so
            // a link that drops between them lands here. Nothing is lost, but
            // it is under a name nobody chose — which is only better than lost
            // if the panel says so rather than the log.
            log::warn!(
                "{} could not be put back after a failed replacement and is at {}: {back}",
                dest.display(),
                aside.display()
            );
            return Err(io::Error::other(t_fmt(
                L10nKey::FileDropLeftAside,
                &[("name", &aside_name)],
            )));
        }
        return Err(e);
    }
    if let Err(e) = host.remove(&aside, true) {
        // The copy is in place and the drop succeeded; all that is left is the
        // old thing under a name nobody asked for.
        log::warn!(
            "{} outlived the copy that replaced it: {e}",
            aside.display()
        );
    }
    Ok(())
}

/// A name in `dir` that nothing is using yet, for a copy to land on before it
/// takes the destination's place. Returned with the bare name as well as the
/// path, because the one message that has to name it is a sentence in the
/// panel, where a whole path — on a remote host, someone else's whole path —
/// is not what the sentence wants.
///
/// The leading dot keeps the working copy out of the way of a tree that hides
/// dotfiles, and the tag says what it is to anyone who finds one that outlived
/// the copy that made it.
fn free_name_beside(
    host: &dyn Host,
    dir: &Path,
    tag: &str,
    name: &str,
) -> io::Result<(PathBuf, String)> {
    for n in 0..WORKING_NAME_TRIES {
        let candidate = match n {
            0 => format!(".lyrel-{tag}-{name}"),
            n => format!(".lyrel-{tag}-{n}-{name}"),
        };
        let path = host.join(dir, &candidate);
        if !host.exists(&path) {
            return Ok((path, candidate));
        }
    }
    Err(io::Error::other(
        t(L10nKey::FileDropNoWorkingName).to_string(),
    ))
}

fn copy_tree(
    source: &dyn Host,
    host: &dyn Host,
    src: &Path,
    dest: &Path,
    depth: usize,
    tracker: &mut TransferTracker<'_>,
) -> io::Result<()> {
    tracker.check_cancel()?;
    if depth > MAX_DEPTH {
        return Err(io::Error::other(t_fmt(
            L10nKey::FileDropTooDeep,
            &[("n", &MAX_DEPTH.to_string())],
        )));
    }
    // Same-host remote copy: ask the remote server to copy files/directories
    // directly on disk, preserving permission bits without pulling bytes
    // through the desktop or hitting the 63 MiB frame cap.
    if depth == 0 && source.id() == host.id() && !host.id().is_local() {
        match host.copy_path(src, dest) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            Err(e) => return Err(e),
        }
    }
    let meta = source.stat(src)?;
    if !meta.is_dir {
        return copy_file(source, host, src, dest, meta.len, tracker);
    }
    host.create_dir(dest, true)?;
    if source.id().is_local() {
        // Keep native names locally: Host directory entries carry UTF-8 wire
        // names, whereas a local filesystem can also contain non-UTF-8 names.
        for entry in std::fs::read_dir(src)? {
            tracker.check_cancel()?;
            let entry = entry?;
            let name = entry.file_name();
            let child = if host.id().is_local() {
                dest.join(&name)
            } else {
                host.join(dest, &name.to_string_lossy())
            };
            copy_tree(source, host, &entry.path(), &child, depth + 1, tracker)?;
        }
    } else {
        for entry in source.read_dir(src, None)? {
            tracker.check_cancel()?;
            let child_source = source.join(src, &entry.name);
            let child = host.join(dest, &entry.name);
            copy_tree(source, host, &child_source, &child, depth + 1, tracker)?;
        }
    }
    Ok(())
}

fn copy_file(
    source: &dyn Host,
    host: &dyn Host,
    src: &Path,
    dest: &Path,
    len: u64,
    tracker: &mut TransferTracker<'_>,
) -> io::Result<()> {
    tracker.check_cancel()?;
    let label = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| src.display().to_string());
    // One syscall path locally, and the one that keeps the mode bits:
    // `write_file` would drop the executable bit off every script copied in.
    if source.id().is_local() && host.id().is_local() {
        // Except onto a WSL share: `fs::copy` is `CopyFileEx` on Windows, which
        // brings a downloaded file's `Zone.Identifier` stream along, and the
        // share keeps that as a second file beside the first (#942). The
        // distro has no use for the mark, and Linux mode bits are the share's
        // to pick anyway, so only the contents go.
        if lyrel_core::lyrel_protocol::host::local::is_wsl_share(dest) {
            let mut from = std::fs::File::open(src)?;
            let mut to = std::fs::File::create(dest)?;
            io::copy(&mut from, &mut to)?;
            return Ok(());
        }
        std::fs::copy(src, dest)?;
        return Ok(());
    }

    // Local -> Remote streaming upload via Host::open_write.
    if source.id().is_local() && !host.id().is_local() {
        match host.open_write(dest) {
            Ok(mut writer) => {
                let mut file = std::fs::File::open(src)?;
                let mut buf = vec![0u8; SEGMENT_BYTES as usize];
                loop {
                    if let Err(e) = tracker.check_cancel() {
                        writer.cancel();
                        return Err(e);
                    }
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    if let Err(e) = writer.write_segment(&buf[..n]) {
                        writer.cancel();
                        return Err(e);
                    }
                    tracker.advance(n as u64, &label);
                }
                if let Err(e) = tracker.check_cancel() {
                    writer.cancel();
                    return Err(e);
                }
                writer.commit()?;
                if len == 0 {
                    tracker.advance(0, &label);
                }
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            Err(e) => return Err(e),
        }
    }

    // Remote -> Local streaming download via Host::open_read.
    if !source.id().is_local() && host.id().is_local() {
        match source.open_read(src) {
            Ok(mut reader) => {
                let mut file = std::fs::File::create(dest)?;
                let res = stream_reader_to_file(&mut *reader, &mut file, &label, tracker);
                if let Err(e) = res {
                    drop(file);
                    let _ = std::fs::remove_file(dest);
                    return Err(e);
                }
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            Err(e) => return Err(e),
        }
    }

    // Remote -> Remote streaming copy when both sides support sessions.
    if !source.id().is_local() && !host.id().is_local() {
        if let (Ok(mut reader), Ok(mut writer)) = (source.open_read(src), host.open_write(dest)) {
            let meta = reader.meta();
            let mut copied = 0u64;
            while copied < meta.len {
                if let Err(e) = tracker.check_cancel() {
                    writer.cancel();
                    return Err(e);
                }
                let want = (meta.len - copied).min(SEGMENT_BYTES);
                let chunk = match reader.read_segment(want) {
                    Ok(chunk) => chunk,
                    Err(e) => {
                        writer.cancel();
                        return Err(e);
                    }
                };
                if chunk.is_empty() {
                    writer.cancel();
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "unexpected EOF during streaming remote copy",
                    ));
                }
                if let Err(e) = writer.write_segment(&chunk) {
                    writer.cancel();
                    return Err(e);
                }
                copied += chunk.len() as u64;
                tracker.advance(chunk.len() as u64, &label);
            }
            if let Err(e) = tracker.check_cancel() {
                writer.cancel();
                return Err(e);
            }
            writer.commit()?;
            if meta.len == 0 {
                tracker.advance(0, &label);
            }
            return Ok(());
        }
    }

    if len > REMOTE_FILE_MAX {
        return Err(io::Error::other(t_fmt(
            L10nKey::FileDropTooLarge,
            &[("limit", &(REMOTE_FILE_MAX / (1024 * 1024)).to_string())],
        )));
    }
    let bytes = source.read_file(src, REMOTE_FILE_MAX)?;
    tracker.check_cancel()?;
    host.write_file(dest, &bytes)?;
    tracker.advance(bytes.len() as u64, &label);
    Ok(())
}

fn stream_reader_to_file(
    reader: &mut dyn lyrel_core::host::HostRead,
    file: &mut std::fs::File,
    label: &str,
    tracker: &mut TransferTracker<'_>,
) -> io::Result<()> {
    let total = reader.meta().len;
    let mut read = 0u64;
    while read < total {
        tracker.check_cancel()?;
        let want = (total - read).min(SEGMENT_BYTES);
        let chunk = reader.read_segment(want)?;
        if chunk.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("unexpected EOF after {read} of {total} bytes"),
            ));
        }
        file.write_all(&chunk)?;
        read += chunk.len() as u64;
        tracker.advance(chunk.len() as u64, label);
    }
    tracker.check_cancel()?;
    if total == 0 {
        tracker.advance(0, label);
    }
    Ok(())
}

/// Fetch `src` from `host` into a new entry in the local directory `dir`.
///
/// The counterpart of a drop, for the direction a drop cannot go: the tree's
/// rows name paths on the host, and this is how one comes back to this
/// machine — a file as itself, a directory through the same recursive walk a
/// drop uses. Named the way the SFTP panel's Download names things — the
/// remote name, numbered rather than written over when it is taken.
///
/// `max` is the ceiling on the file; over it, nothing is transferred. For a
/// remote host that is [`REMOTE_FILE_MAX`], since `read_file` answers in a
/// single control frame just as `write_file` asks in one.
#[cfg(test)]
pub(crate) fn download_path(
    host: &dyn Host,
    src: &Path,
    dir: &Path,
    max: u64,
) -> io::Result<PathBuf> {
    let mut tracker = TransferTracker {
        bytes_done: 0,
        bytes_total: 0,
        cancel: &CancelToken::default(),
        progress: &mut |_| {},
    };
    download_one_path(host, src, dir, Some(max), &mut tracker)
}

/// Stream one or more remote paths (files or directories) into `dir`,
/// supporting files beyond 63 MiB via [`Host::open_read`] with live progress
/// and cancellation. Falls back to [`Host::read_file`] bounded by
/// [`REMOTE_FILE_MAX`] when the peer does not support segmented reads.
pub(crate) fn download_paths_streaming(
    host: &dyn Host,
    sources: &[PathBuf],
    dir: &Path,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(TransferProgress),
) -> io::Result<Vec<PathBuf>> {
    let bytes_total = sources
        .iter()
        .map(|src| measure_tree_bytes(host, src, 0))
        .fold(0u64, u64::saturating_add);
    let mut tracker = TransferTracker {
        bytes_done: 0,
        bytes_total,
        cancel,
        progress,
    };
    let mut landed = Vec::with_capacity(sources.len());
    for src in sources {
        tracker.check_cancel()?;
        let dest = download_one_path(host, src, dir, None, &mut tracker)?;
        landed.push(dest);
    }
    Ok(landed)
}

fn download_one_path(
    host: &dyn Host,
    src: &Path,
    dir: &Path,
    legacy_cap: Option<u64>,
    tracker: &mut TransferTracker<'_>,
) -> io::Result<PathBuf> {
    tracker.check_cancel()?;
    let name = lyrel_core::host::path::file_name(src, host.separator()).unwrap_or_default();
    // A remote name is whatever the far side's filesystem allows, which can be
    // a path on this one.
    if !crate::daemon::ssh::sftp::safe_local_name(&name) {
        return Err(io::Error::other(t_fmt(
            L10nKey::SftpErrorUnsafeRemoteName,
            &[("name", &format!("{name:?}"))],
        )));
    }
    let meta = host.stat(src)?;
    std::fs::create_dir_all(dir)?;
    if meta.is_dir {
        let local = lyrel_core::host::local::LocalHost::shared();
        // The same numbered-name dance as a file, claimed by `create_dir`
        // instead of `create_new`, so two downloads racing still get their
        // own tree rather than one merging into the other.
        for _ in 0..WORKING_NAME_TRIES {
            let Some(dest) =
                crate::ui::sftp::free_local_path(dir, &name, &Default::default(), true)
            else {
                break;
            };
            match std::fs::create_dir(&dest) {
                Ok(()) => {
                    if let Err(e) = copy_tree(host, local.as_ref(), src, &dest, 0, tracker) {
                        let _ = std::fs::remove_dir_all(&dest);
                        return Err(e);
                    }
                    return Ok(dest);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        return Err(io::Error::other(t_fmt(
            L10nKey::SftpErrorNoFreeLocalName,
            &[("name", &name)],
        )));
    }

    // When no explicit legacy cap is forced, prefer streaming via open_read so
    // files larger than 63 MiB stream directly to disk with progress & cancel.
    if legacy_cap.is_none() {
        match host.open_read(src) {
            Ok(mut reader) => {
                for _ in 0..WORKING_NAME_TRIES {
                    let Some(dest) =
                        crate::ui::sftp::free_local_path(dir, &name, &Default::default(), false)
                    else {
                        break;
                    };
                    let mut file = match std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&dest)
                    {
                        Ok(file) => file,
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(e),
                    };
                    if let Err(e) = stream_reader_to_file(&mut *reader, &mut file, &name, tracker) {
                        drop(file);
                        let _ = std::fs::remove_file(&dest);
                        return Err(e);
                    }
                    return Ok(dest);
                }
                return Err(io::Error::other(t_fmt(
                    L10nKey::SftpErrorNoFreeLocalName,
                    &[("name", &name)],
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            Err(e) => return Err(e),
        }
    }

    let max = legacy_cap.unwrap_or(REMOTE_FILE_MAX);
    // Asked up front so the answer is the limit, not whatever the far end
    // says when `read_file` refuses — and so nothing crosses the wire first.
    if meta.len > max {
        return Err(io::Error::other(t_fmt(
            L10nKey::FileTreeDownloadTooLarge,
            &[("limit", &(max / (1024 * 1024)).to_string())],
        )));
    }
    let bytes = host.read_file(src, max)?;
    tracker.check_cancel()?;
    // The name is chosen only once the bytes are here, and taken with
    // `create_new`: two downloads of the same file racing each other each get
    // their own number instead of one landing on the other.
    for _ in 0..WORKING_NAME_TRIES {
        let Some(dest) = crate::ui::sftp::free_local_path(dir, &name, &Default::default(), false)
        else {
            break;
        };
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if let Err(e) = file.write_all(&bytes) {
            drop(file);
            let _ = std::fs::remove_file(&dest);
            return Err(e);
        }
        tracker.advance(bytes.len() as u64, &name);
        return Ok(dest);
    }
    Err(io::Error::other(t_fmt(
        L10nKey::SftpErrorNoFreeLocalName,
        &[("name", &name)],
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_core::host::local::LocalHost;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyrel-drop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn write(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    /// The working files a replacement makes, and is supposed to take away
    /// again whichever way it ends.
    fn leavings(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".lyrel-"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_dropped_file_lands_in_the_directory_it_was_dropped_on() {
        let root = scratch("one-file");
        let src = root.join("from/note.txt");
        write(&src, "hello");
        let dest_dir = root.join("into");
        std::fs::create_dir_all(&dest_dir).unwrap();

        let report = copy_into_dir(&*LocalHost::shared(), &[src], &dest_dir, false);

        assert_eq!(report.copied, vec!["note.txt".to_string()]);
        assert!(report.errors.is_empty());
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("note.txt")).unwrap(),
            "hello"
        );
    }

    #[test]
    fn a_dropped_folder_brings_everything_under_it() {
        let root = scratch("folder");
        write(&root.join("from/pkg/a.txt"), "a");
        write(&root.join("from/pkg/deep/b.txt"), "b");
        let dest_dir = root.join("into");
        std::fs::create_dir_all(&dest_dir).unwrap();

        let report = copy_into_dir(
            &*LocalHost::shared(),
            &[root.join("from/pkg")],
            &dest_dir,
            false,
        );

        assert_eq!(report.copied, vec!["pkg".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("pkg/deep/b.txt")).unwrap(),
            "b"
        );
    }

    #[test]
    fn an_executable_stays_executable() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let root = scratch("mode");
            let src = root.join("from/run.sh");
            write(&src, "#!/bin/sh\n");
            std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o755)).unwrap();
            let dest_dir = root.join("into");
            std::fs::create_dir_all(&dest_dir).unwrap();

            copy_into_dir(&*LocalHost::shared(), &[src], &dest_dir, false);

            let mode = std::fs::metadata(dest_dir.join("run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "the executable bit did not survive");
        }
    }

    #[test]
    fn a_name_already_there_is_reported_and_nothing_is_written() {
        let root = scratch("conflict");
        let src = root.join("from/note.txt");
        write(&src, "new");
        let dest_dir = root.join("into");
        write(&dest_dir.join("note.txt"), "old");
        let other = root.join("from/fresh.txt");
        write(&other, "fresh");

        let report = copy_into_dir(
            &*LocalHost::shared(),
            &[src.clone(), other],
            &dest_dir,
            false,
        );

        assert_eq!(report.conflicts, vec!["note.txt".to_string()]);
        assert!(
            report.copied.is_empty(),
            "the answer governs the whole drop"
        );
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("note.txt")).unwrap(),
            "old"
        );
        assert!(!dest_dir.join("fresh.txt").exists());
    }

    #[test]
    fn replacing_a_folder_leaves_what_was_dropped_and_not_the_union() {
        let root = scratch("replace");
        write(&root.join("from/pkg/new.txt"), "new");
        let dest_dir = root.join("into");
        write(&dest_dir.join("pkg/stale.txt"), "stale");

        let report = copy_into_dir(
            &*LocalHost::shared(),
            &[root.join("from/pkg")],
            &dest_dir,
            true,
        );

        assert_eq!(report.copied, vec!["pkg".to_string()]);
        assert!(dest_dir.join("pkg/new.txt").exists());
        assert!(
            !dest_dir.join("pkg/stale.txt").exists(),
            "replacing a folder must not merge into it"
        );
    }

    #[test]
    fn two_dropped_items_of_the_same_name_do_not_land_on_top_of_each_other() {
        let root = scratch("same-name");
        let first = root.join("from/a/notes.md");
        let second = root.join("from/b/notes.md");
        write(&first, "first");
        write(&second, "second");
        let dest_dir = root.join("into");
        std::fs::create_dir_all(&dest_dir).unwrap();

        let report = copy_into_dir(&*LocalHost::shared(), &[first, second], &dest_dir, false);

        assert_eq!(report.copied, vec!["notes.md".to_string()]);
        assert_eq!(
            report.errors.len(),
            1,
            "the one that could not be written has to be said out loud"
        );
        assert_eq!(report.errors[0].0, "notes.md");
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("notes.md")).unwrap(),
            "first",
            "the first claim on the name stands"
        );
    }

    #[test]
    fn the_pass_that_carries_the_answer_does_not_ask_again() {
        let root = scratch("no-re-ask");
        let src = root.join("from/note.txt");
        write(&src, "new");
        let dest_dir = root.join("into");
        write(&dest_dir.join("note.txt"), "old");

        let asked = copy_into_dir(
            &*LocalHost::shared(),
            std::slice::from_ref(&src),
            &dest_dir,
            false,
        );
        assert_eq!(asked.conflicts, vec!["note.txt".to_string()]);

        let answered = copy_into_dir(&*LocalHost::shared(), &[src], &dest_dir, true);

        assert_eq!(answered.copied, vec!["note.txt".to_string()]);
        assert!(
            answered.conflicts.is_empty(),
            "the question was already answered: asking it again re-opens the dialog, \
             and the panel reports conflicts instead of errors, so it also hides \
             whatever went wrong on this pass"
        );
    }

    #[test]
    fn a_finished_replacement_leaves_no_working_files_behind() {
        let root = scratch("replace-clean");
        let src = root.join("from/note.txt");
        write(&src, "new");
        let dest_dir = root.join("into");
        write(&dest_dir.join("note.txt"), "old");

        let report = copy_into_dir(&*LocalHost::shared(), &[src], &dest_dir, true);

        assert_eq!(report.copied, vec!["note.txt".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("note.txt")).unwrap(),
            "new"
        );
        assert!(
            leavings(&dest_dir).is_empty(),
            "the replacement left its working files behind: {:?}",
            leavings(&dest_dir)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_that_fails_partway_leaves_what_was_there() {
        let root = scratch("replace-fails");
        // A walk that cannot finish: the copy gets deep enough to have written
        // part of itself before it gives up, which is the shape of the full
        // disk and the dropped connection this path exists for.
        let src = root.join("from/pkg");
        write(&src.join("a.txt"), "a");
        std::os::unix::fs::symlink(&src, src.join("loop")).unwrap();
        let dest_dir = root.join("into");
        write(&dest_dir.join("pkg/keep.txt"), "keep");

        let report = copy_into_dir(&*LocalHost::shared(), &[src], &dest_dir, true);

        assert_eq!(report.errors.len(), 1);
        assert!(report.copied.is_empty());
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("pkg/keep.txt")).unwrap(),
            "keep",
            "a copy that failed took the destination down with it"
        );
        assert!(
            leavings(&dest_dir).is_empty(),
            "the failed copy was left behind: {:?}",
            leavings(&dest_dir)
        );
    }

    #[test]
    fn a_row_dropped_back_on_its_own_folder_does_nothing() {
        let root = scratch("same-dir");
        let src = root.join("here/note.txt");
        write(&src, "hello");

        let report = copy_into_dir(&*LocalHost::shared(), &[src], &root.join("here"), false);

        assert!(report.copied.is_empty());
        assert!(report.errors.is_empty(), "a miss is not an error");
        assert!(report.conflicts.is_empty());
    }

    #[test]
    fn a_drag_abandoned_on_the_folder_it_started_from_says_nothing() {
        let root = scratch("abandoned");
        let pkg = root.join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();

        let report = copy_into_dir(
            &*LocalHost::shared(),
            std::slice::from_ref(&pkg),
            &pkg,
            false,
        );

        assert!(report.copied.is_empty());
        assert!(
            report.errors.is_empty(),
            "letting go where you picked it up is not an error"
        );
    }

    #[test]
    fn a_folder_cannot_be_copied_into_itself() {
        let root = scratch("into-itself");
        write(&root.join("pkg/deep/a.txt"), "a");

        let report = copy_into_dir(
            &*LocalHost::shared(),
            &[root.join("pkg")],
            &root.join("pkg/deep"),
            false,
        );

        assert_eq!(report.errors.len(), 1);
        assert!(report.copied.is_empty());
    }

    #[test]
    fn a_path_that_is_not_on_this_machine_is_refused_rather_than_guessed_at() {
        let root = scratch("elsewhere");
        let dest_dir = root.join("into");
        std::fs::create_dir_all(&dest_dir).unwrap();

        let report = copy_into_dir(
            &*LocalHost::shared(),
            &[PathBuf::from("/srv/on-the-far-end/note.txt")],
            &dest_dir,
            false,
        );

        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].0, "note.txt");
        assert!(report.copied.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_cycle_cannot_make_the_copy_walk_forever() {
        let root = scratch("cycle");
        let src = root.join("from/pkg");
        std::fs::create_dir_all(&src).unwrap();
        std::os::unix::fs::symlink(&src, src.join("loop")).unwrap();
        let dest_dir = root.join("into");
        std::fs::create_dir_all(&dest_dir).unwrap();

        let report = copy_into_dir(&*LocalHost::shared(), &[src], &dest_dir, false);

        assert_eq!(report.errors.len(), 1, "the walk has to stop and say so");
        assert!(report.copied.is_empty());
    }

    #[test]
    fn a_download_lands_under_its_name_and_numbers_a_second_copy() {
        let root = scratch("download");
        let src = root.join("far/report.log");
        write(&src, "hello");
        let into = root.join("Downloads");

        let first = download_path(&*LocalHost::shared(), &src, &into, 1024).unwrap();
        let second = download_path(&*LocalHost::shared(), &src, &into, 1024).unwrap();

        assert_eq!(first, into.join("report.log"));
        assert_eq!(second, into.join("report (2).log"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "hello");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "hello");
    }

    #[test]
    fn a_download_over_the_limit_says_so_and_writes_nothing() {
        let root = scratch("download-big");
        let src = root.join("far/big.bin");
        write(&src, &"x".repeat(4096));
        let into = root.join("Downloads");

        let err = download_path(&*LocalHost::shared(), &src, &into, 1024).unwrap_err();

        assert_eq!(
            err.to_string(),
            t_fmt(L10nKey::FileTreeDownloadTooLarge, &[("limit", "0")])
        );
        assert!(!into.join("big.bin").exists());
    }

    #[test]
    fn a_folder_downloads_as_a_folder_tree() {
        let root = scratch("download-dir");
        let src = root.join("far/pkg");
        write(&src.join("lib/a.rs"), "a");
        write(&src.join("nested/deep/b.rs"), "b");
        write(&src.join("top.txt"), "t");
        let into = root.join("Downloads");

        let first = download_path(&*LocalHost::shared(), &src, &into, 1024).unwrap();
        let second = download_path(&*LocalHost::shared(), &src, &into, 1024).unwrap();

        assert_eq!(first, into.join("pkg"));
        assert_eq!(second, into.join("pkg (2)"));
        for dest in [&first, &second] {
            assert_eq!(std::fs::read_to_string(dest.join("lib/a.rs")).unwrap(), "a");
            assert_eq!(
                std::fs::read_to_string(dest.join("nested/deep/b.rs")).unwrap(),
                "b"
            );
            assert_eq!(std::fs::read_to_string(dest.join("top.txt")).unwrap(), "t");
        }
    }

    struct FakeWindowsRemoteHost {
        id: lyrel_core::host::HostId,
        root: PathBuf,
        local: lyrel_core::host::SharedHost,
    }

    impl FakeWindowsRemoteHost {
        fn map(&self, p: &Path) -> PathBuf {
            let raw = p.to_string_lossy();
            let stripped = raw
                .strip_prefix("C:\\")
                .or_else(|| raw.strip_prefix("C:/"))
                .unwrap_or(&raw);
            let mut out = self.root.clone();
            for part in stripped.split(['\\', '/']).filter(|s| !s.is_empty()) {
                out.push(part);
            }
            out
        }
    }

    impl Host for FakeWindowsRemoteHost {
        fn id(&self) -> lyrel_core::host::HostId {
            self.id
        }
        fn is_connected(&self) -> bool {
            true
        }
        fn separator(&self) -> char {
            '\\'
        }
        fn is_absolute(&self, p: &Path) -> bool {
            lyrel_core::host::path::is_absolute(p, '\\')
        }
        fn read_dir(
            &self,
            dir: &Path,
            root: Option<&Path>,
        ) -> io::Result<Vec<lyrel_core::host::Entry>> {
            self.local
                .read_dir(&self.map(dir), root.map(|r| self.map(r)).as_deref())
        }
        fn stat(&self, p: &Path) -> io::Result<lyrel_core::host::Meta> {
            self.local.stat(&self.map(p))
        }
        fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
            self.local.read_file(&self.map(p), max_bytes)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.local.canonicalize(&self.map(p))
        }
        fn search(
            &self,
            _roots: &[PathBuf],
            _query: &str,
            _limit: usize,
            _max_dirs: usize,
            _show_hidden: bool,
        ) -> io::Result<Vec<lyrel_core::host::SearchHit>> {
            Ok(Vec::new())
        }
        fn search_content(
            &self,
            _roots: &[PathBuf],
            _query: &lyrel_core::host::ContentQuery,
            _limits: &lyrel_core::host::ContentLimits,
        ) -> io::Result<lyrel_core::host::ContentResults> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "test stub"))
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<lyrel_core::host::Meta> {
            self.local.write_file(&self.map(p), bytes)
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.local.create_file_new(&self.map(p))
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.local.create_dir(&self.map(p), recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.local.rename(&self.map(from), &self.map(to))
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.local.remove(&self.map(p), recursive)
        }
        fn repo_root(&self, _p: &Path) -> io::Result<Option<PathBuf>> {
            Ok(None)
        }
        fn git(&self, _cwd: &Path, _args: &[&str]) -> io::Result<lyrel_core::host::Output> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "test stub"))
        }
        fn shells(&self) -> io::Result<lyrel_core::host::ShellInventory> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "test stub"))
        }
        fn watch(&self, _dirs: &[PathBuf]) -> io::Result<lyrel_core::host::WatchSub> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "test stub"))
        }
    }

    #[test]
    fn windows_remote_paths_extract_leaf_and_parent_across_os() {
        let root = scratch("win-remote");
        write(&root.join("work").join("a.txt"), "payload");
        std::fs::create_dir_all(root.join("dest")).unwrap();
        let remote = FakeWindowsRemoteHost {
            id: lyrel_core::host::HostId(9901),
            root: root.clone(),
            local: LocalHost::new(),
        };

        let src = PathBuf::from(r"C:\work\a.txt");
        // Dropping onto its own parent is a silent no-op.
        let noop = copy_between_hosts(
            &remote,
            &remote,
            std::slice::from_ref(&src),
            Path::new(r"C:\work"),
            false,
        );
        assert!(noop.copied.is_empty());
        assert!(noop.errors.is_empty());

        // Copying to another folder extracts `a.txt` via Windows separator rules.
        let report = copy_between_hosts(
            &remote,
            &remote,
            std::slice::from_ref(&src),
            Path::new(r"C:\dest"),
            false,
        );
        assert_eq!(report.copied, ["a.txt"]);
        assert!(report.errors.is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("dest").join("a.txt")).unwrap(),
            "payload"
        );

        // Downloading extracts `a.txt` as the local filename.
        let downloads = root.join("downloads");
        let landed = download_path(&remote, &src, &downloads, 1024).unwrap();
        assert_eq!(landed, downloads.join("a.txt"));
        assert_eq!(std::fs::read_to_string(&landed).unwrap(), "payload");
    }
}
