use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use lyrel_protocol::host::transfer::{
    BatchCopyReport, BatchTransferSummary, CancelToken, CopyOptions, CopyPair, FileTransferResult,
    PreflightConflict, TransferOutcome, UnknownVerification, copy_batch,
};
use lyrel_protocol::host::{Host, SharedHost};
use serde_json::{Value, json};

use crate::backend::Backend;
use crate::cli::CpArgs;
use crate::commands::{Outcome, Report};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Endpoint {
    machine: Option<String>,
    raw_path: String,
    path: PathBuf,
    label: String,
}

impl Endpoint {
    fn parse(raw: &str, default_machine: Option<&str>) -> Result<Self> {
        if raw.is_empty() {
            bail!("cp path must not be empty");
        }
        let (machine, raw_path) = split_machine_prefix(raw, default_machine)?;
        let label = match &machine {
            Some(name) => format!("{name}:{raw_path}"),
            None => raw_path.clone(),
        };
        Ok(Self {
            machine,
            path: PathBuf::from(&raw_path),
            raw_path,
            label,
        })
    }

    fn label_for_path(&self, resolved: &Path) -> String {
        let display = resolved.to_string_lossy();
        match &self.machine {
            Some(name) => format!("{name}:{display}"),
            None => display.into_owned(),
        }
    }
}

fn is_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn split_machine_prefix(
    raw: &str,
    default_machine: Option<&str>,
) -> Result<(Option<String>, String)> {
    // Windows drive letters (`C:\...`, `C:/...`, `C:file`) and UNC/rooted/relative
    // paths never carry a `<machine>:` prefix.
    if is_windows_drive_prefix(raw)
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with(".\\")
        || raw.starts_with("..\\")
    {
        return Ok((default_machine.map(str::to_string), raw.to_string()));
    }

    if let Some(colon) = raw.find(':') {
        let prefix = &raw[..colon];
        if !prefix.contains('/') && !prefix.contains('\\') {
            if prefix.is_empty() {
                bail!("invalid cp path '{raw}': missing machine name before ':'");
            }
            let rest = &raw[colon + 1..];
            if rest.is_empty() {
                bail!("invalid cp path '{raw}': missing path after '{prefix}:'");
            }
            return Ok((Some(prefix.to_string()), rest.to_string()));
        }
    }

    Ok((default_machine.map(str::to_string), raw.to_string()))
}

fn resolve_local_path(host: &dyn Host, path: &Path) -> Result<PathBuf> {
    if host.is_absolute(path) || !host.id().is_local() {
        return Ok(path.to_path_buf());
    }
    let cwd = std::env::current_dir().context("reading current working directory")?;
    Ok(cwd.join(path))
}

fn file_basename(raw_path: &str, path: &Path, sep: char) -> Result<String> {
    let trimmed = raw_path.trim_end_matches(['/', '\\']);
    if let Some(name) = trimmed
        .rsplit(['/', '\\', sep])
        .find(|part| !part.is_empty())
        && name != "."
        && name != ".."
    {
        return Ok(name.to_string());
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| anyhow::anyhow!("cannot determine filename from source path '{raw_path}'"))
}

pub fn cp(
    args: CpArgs,
    default_machine: Option<&str>,
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    let Some((dest_raw, source_raws)) = args.paths.split_last() else {
        bail!("cp requires at least one source and a destination");
    };
    if source_raws.is_empty() {
        bail!("cp requires at least one source and a destination");
    }

    let mut sources = Vec::with_capacity(source_raws.len());
    for raw in source_raws {
        sources.push(Endpoint::parse(raw, default_machine)?);
    }
    let dest = Endpoint::parse(dest_raw, default_machine)?;

    let source_machine = sources[0].machine.clone();
    if sources.iter().any(|s| s.machine != source_machine) {
        bail!("all source paths in one `lyrel cp` command must be on the same machine");
    }

    let source_host = backend.host_for_machine(source_machine.as_deref())?;
    let dest_host: SharedHost = if dest.machine == source_machine {
        source_host.clone()
    } else {
        backend.host_for_machine(dest.machine.as_deref())?
    };

    let resolved_dest_root = resolve_local_path(&*dest_host, &dest.path)?;
    let dest_ends_with_sep = dest.raw_path.ends_with('/') || dest.raw_path.ends_with('\\');
    let dest_meta = dest_host.stat(&resolved_dest_root);
    let dest_is_dir = dest_meta.as_ref().is_ok_and(|m| m.is_dir);

    // Multi-source copy requires an existing destination directory.
    if sources.len() > 1 && !dest_is_dir {
        let reason = match dest_meta {
            Ok(_) => format!(
                "destination '{}' is not a directory (required when copying multiple files)",
                dest.label
            ),
            Err(err) => format!("destination '{}': {err}", dest.label),
        };
        let conflict = PreflightConflict {
            source: sources[0].label.clone(),
            destination: dest.label.clone(),
            reason: reason.clone(),
        };
        let files = sources
            .iter()
            .map(|s| {
                FileTransferResult::with_outcome(
                    s.label.clone(),
                    Some(dest.label.clone()),
                    TransferOutcome::NotStarted,
                    0,
                    Some(reason.clone()),
                )
            })
            .collect();
        let report = BatchCopyReport {
            preflight_ok: false,
            conflicts: vec![conflict],
            summary: BatchTransferSummary::new(files),
            verifications: Vec::new(),
        };
        return Ok(render_outcome(&report));
    }

    let target_into_dir = sources.len() > 1 || dest_is_dir || dest_ends_with_sep;
    let mut pairs = Vec::with_capacity(sources.len());
    for src in &sources {
        let src_path = resolve_local_path(&*source_host, &src.path)?;
        let dst_path = if target_into_dir {
            let name = file_basename(&src.raw_path, &src_path, source_host.separator())?;
            dest_host.join(&resolved_dest_root, &name)
        } else {
            resolved_dest_root.clone()
        };
        let dst_label = dest.label_for_path(&dst_path);
        pairs.push(CopyPair {
            source_label: src.label.clone(),
            source_path: src_path,
            destination_label: dst_label,
            destination_path: dst_path,
        });
    }

    let options = CopyOptions {
        no_clobber: args.no_clobber,
        ..CopyOptions::default()
    };
    let cancel = CancelToken::default();
    let dest_machine_for_reconnect = dest.machine.clone();
    let mut reconnect = || -> io::Result<SharedHost> {
        backend
            .reconnect_host(dest_machine_for_reconnect.as_deref())
            .map_err(|err| io::Error::other(err.to_string()))
    };

    let report = copy_batch(
        &*source_host,
        &*dest_host,
        &pairs,
        options,
        &cancel,
        Some(&mut reconnect),
        !args.no_retry_unknown,
    );

    Ok(render_outcome(&report))
}

fn render_outcome(report: &BatchCopyReport) -> Outcome {
    let human = format_human(report);
    let json = format_json(report);
    let rendered = Report { human, json };
    if report.succeeded() {
        Outcome::Report(rendered)
    } else {
        Outcome::Exit(1, rendered)
    }
}

fn format_json(report: &BatchCopyReport) -> Value {
    json!({
        "ok": report.succeeded(),
        "preflight_ok": report.preflight_ok,
        "conflicts": report.conflicts,
        "files": report.summary.files,
        "verifications": report.verifications,
    })
}

fn format_human(report: &BatchCopyReport) -> String {
    let mut lines = Vec::new();
    if !report.preflight_ok {
        lines.push("cp preflight failed (no files written):".to_string());
        for conflict in &report.conflicts {
            lines.push(format!(
                "  conflict  {}: {}",
                conflict.destination, conflict.reason
            ));
        }
        return lines.join("\n");
    }

    for file in &report.summary.files {
        let dest = file.destination.as_deref().unwrap_or("-");
        let mut line = format!(
            "{:<14} {} -> {} ({} B)",
            file.outcome.as_str(),
            file.source,
            dest,
            file.bytes_transferred
        );
        if let Some(err) = &file.error {
            line.push_str(&format!(": {err}"));
        }
        lines.push(line);
    }

    for record in &report.verifications {
        let detail = match &record.verification {
            UnknownVerification::AlreadyApplied { .. } => {
                "already_applied (retransmit skipped)".to_string()
            }
            UnknownVerification::NeedsRetransmit { .. } => {
                if record.retransmitted {
                    let outcome = record
                        .retry_outcome
                        .map(|o| o.as_str())
                        .unwrap_or("unknown");
                    if let Some(err) = &record.retry_error {
                        format!("needs_retransmit (retransmitted: {outcome}: {err})")
                    } else {
                        format!("needs_retransmit (retransmitted: {outcome})")
                    }
                } else {
                    "needs_retransmit (retransmit skipped by --no-retry-unknown)".to_string()
                }
            }
            UnknownVerification::Unverified { error } => format!("unverified ({error})"),
        };
        lines.push(format!(
            "{:<14} {}: {detail}",
            "verified", record.destination
        ));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use lyrel_protocol::host::local::LocalHost;
    use lyrel_protocol::host::{
        ContentLimits, ContentQuery, ContentResults, Entry, Host, HostId, HostRead, HostWrite,
        Meta, Output, SearchHit, SharedHost, ShellInventory, ValidatedRead, WatchSub,
    };

    use super::*;
    use crate::address::Context;
    use crate::commands::execute;
    use crate::commands::test_support::{cli, mock};

    /// Test host wrapping `LocalHost` under a distinct remote `HostId` with
    /// optional fault injection on `open_write`.
    struct FakeRemoteHost {
        id: HostId,
        inner: SharedHost,
        write_opens: AtomicUsize,
        fault: Fault,
        commits: Arc<AtomicUsize>,
    }

    #[derive(Clone, Copy)]
    enum Fault {
        None,
        FailSecondFileMidWrite,
        LostCommitAckAppliedSecondFile,
        LostCommitAckNotAppliedSecondFile,
    }

    struct FakeWrite {
        inner: Option<Box<dyn HostWrite>>,
        open_idx: usize,
        writes: usize,
        fault: Fault,
        commits: Arc<AtomicUsize>,
    }

    impl HostWrite for FakeWrite {
        fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.writes += 1;
            if matches!(self.fault, Fault::FailSecondFileMidWrite) && self.open_idx == 2 {
                // Fail after writing the first byte chunk or immediately on
                // small payloads so the staging file is cancelled and the
                // target keeps its old content.
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "simulated mid-transfer disconnect",
                ));
            }
            self.inner.as_mut().expect("writer").write_segment(bytes)
        }

        fn commit(mut self: Box<Self>) -> io::Result<Meta> {
            let inner = self.inner.take().expect("writer");
            match self.fault {
                Fault::LostCommitAckAppliedSecondFile if self.open_idx == 2 => {
                    let _ = inner.commit()?;
                    Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "commit ack lost after remote rename",
                    ))
                }
                Fault::LostCommitAckNotAppliedSecondFile if self.open_idx == 2 => {
                    inner.cancel();
                    Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "commit ack lost before remote rename",
                    ))
                }
                _ => {
                    self.commits.fetch_add(1, Ordering::SeqCst);
                    inner.commit()
                }
            }
        }

        fn cancel(mut self: Box<Self>) {
            if let Some(inner) = self.inner.take() {
                inner.cancel();
            }
        }
    }

    impl Host for FakeRemoteHost {
        fn id(&self) -> HostId {
            self.id
        }
        fn separator(&self) -> char {
            self.inner.separator()
        }
        fn is_absolute(&self, p: &Path) -> bool {
            self.inner.is_absolute(p)
        }
        fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
            self.inner.read_dir(dir, root)
        }
        fn stat(&self, p: &Path) -> io::Result<Meta> {
            self.inner.stat(p)
        }
        fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
            self.inner.read_file(p, max_bytes)
        }
        fn open_read(&self, p: &Path) -> io::Result<Box<dyn HostRead>> {
            self.inner.open_read(p)
        }
        fn open_read_validated(
            &self,
            p: &Path,
            if_none_match: Option<&str>,
        ) -> io::Result<ValidatedRead> {
            self.inner.open_read_validated(p, if_none_match)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(p)
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            max_dirs: usize,
            show_hidden: bool,
        ) -> io::Result<Vec<SearchHit>> {
            self.inner
                .search(roots, query, limit, max_dirs, show_hidden)
        }
        fn search_content(
            &self,
            roots: &[PathBuf],
            query: &ContentQuery,
            limits: &ContentLimits,
        ) -> io::Result<ContentResults> {
            self.inner.search_content(roots, query, limits)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
            self.inner.write_file(p, bytes)
        }
        fn open_write(&self, p: &Path) -> io::Result<Box<dyn HostWrite>> {
            let open_idx = self.write_opens.fetch_add(1, Ordering::SeqCst) + 1;
            let inner = self.inner.open_write(p)?;
            Ok(Box::new(FakeWrite {
                inner: Some(inner),
                open_idx,
                writes: 0,
                fault: self.fault,
                commits: Arc::clone(&self.commits),
            }))
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.inner.create_file_new(p)
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.create_dir(p, recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.remove(p, recursive)
        }
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            self.inner.repo_root(p)
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
            self.inner.git(cwd, args)
        }
        fn shells(&self) -> io::Result<ShellInventory> {
            self.inner.shells()
        }
        fn watch(&self, dirs: &[PathBuf]) -> io::Result<WatchSub> {
            self.inner.watch(dirs)
        }
    }

    fn remote_host(id: u64, fault: Fault, commits: Arc<AtomicUsize>) -> SharedHost {
        Arc::new(FakeRemoteHost {
            id: HostId(id),
            inner: LocalHost::new(),
            write_opens: AtomicUsize::new(0),
            fault,
            commits,
        })
    }

    #[test]
    fn parse_endpoint_distinguishes_windows_drive_letters_from_remote_machines() {
        let win = Endpoint::parse(r"C:\Users\dev\a.txt", None).unwrap();
        assert_eq!(win.machine, None);
        assert_eq!(win.path, PathBuf::from(r"C:\Users\dev\a.txt"));

        let win_slash = Endpoint::parse("D:/work/b.txt", None).unwrap();
        assert_eq!(win_slash.machine, None);
        assert_eq!(win_slash.path, PathBuf::from("D:/work/b.txt"));

        let remote = Endpoint::parse("devbox:/tmp/out.txt", None).unwrap();
        assert_eq!(remote.machine.as_deref(), Some("devbox"));
        assert_eq!(remote.path, PathBuf::from("/tmp/out.txt"));

        let remote_win = Endpoint::parse(r"winbox:C:\temp\out.txt", None).unwrap();
        assert_eq!(remote_win.machine.as_deref(), Some("winbox"));
        assert_eq!(remote_win.path, PathBuf::from(r"C:\temp\out.txt"));
    }

    #[test]
    fn cp_copies_bidirectionally_between_local_and_remote_hosts() {
        let tmp = tempfile::tempdir().unwrap();
        let local_src = tmp.path().join("upload.txt");
        let remote_file = tmp.path().join("remote.txt");
        let local_dl = tmp.path().join("downloaded.txt");
        std::fs::write(&local_src, b"hello remote").unwrap();

        let mut backend = mock();
        backend.machine_hosts.insert(
            Some("devbox".into()),
            remote_host(10, Fault::None, Arc::new(AtomicUsize::new(0))),
        );

        // Local -> Remote
        let src_s = local_src.to_string_lossy().into_owned();
        let dst_s = format!("devbox:{}", remote_file.display());
        let out = execute(
            cli(&["lyrel", "cp", "--json", &src_s, &dst_s]),
            &Context::default(),
            &mut backend,
        )
        .unwrap();
        match out {
            Outcome::Report(r) => {
                assert_eq!(r.json["ok"], true);
                assert_eq!(r.json["files"][0]["outcome"], "completed");
            }
            Outcome::Exit(code, r) => panic!("expected success, got exit {code}: {}", r.human),
        }
        assert_eq!(std::fs::read(&remote_file).unwrap(), b"hello remote");

        // Remote -> Local
        let dl_s = local_dl.to_string_lossy().into_owned();
        let out = execute(
            cli(&["lyrel", "cp", "--json", &dst_s, &dl_s]),
            &Context::default(),
            &mut backend,
        )
        .unwrap();
        assert!(matches!(out, Outcome::Report(_)));
        assert_eq!(std::fs::read(&local_dl).unwrap(), b"hello remote");
    }

    #[test]
    fn cp_preflight_conflict_on_second_target_directory_exits_nonzero_and_leaves_first_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let s1 = src_dir.join("one.txt");
        let s2 = src_dir.join("two.txt");
        std::fs::write(&s1, b"new-1").unwrap();
        std::fs::write(&s2, b"new-2").unwrap();

        let d1 = dst_dir.join("one.txt");
        let d2 = dst_dir.join("two.txt");
        std::fs::write(&d1, b"original-1").unwrap();
        std::fs::create_dir(&d2).unwrap();

        let mut backend = mock();
        let s1_s = s1.to_string_lossy().into_owned();
        let s2_s = s2.to_string_lossy().into_owned();
        let dst_s = dst_dir.to_string_lossy().into_owned();

        let out = execute(
            cli(&["lyrel", "cp", "--json", &s1_s, &s2_s, &dst_s]),
            &Context::default(),
            &mut backend,
        )
        .unwrap();

        match out {
            Outcome::Exit(code, r) => {
                assert_ne!(code, 0);
                assert_eq!(r.json["ok"], false);
                assert_eq!(r.json["preflight_ok"], false);
                assert_eq!(r.json["conflicts"].as_array().unwrap().len(), 1);
                assert!(
                    r.human.contains(&d2.to_string_lossy().into_owned()),
                    "human output must name conflicting second path: {}",
                    r.human
                );
                assert_eq!(
                    r.json["conflicts"][0]["destination"],
                    d2.to_string_lossy().as_ref()
                );
            }
            Outcome::Report(r) => panic!("preflight conflict must exit non-zero: {}", r.human),
        }

        assert_eq!(std::fs::read(&d1).unwrap(), b"original-1");
        assert!(d2.is_dir());
    }

    #[test]
    fn cp_interrupted_on_file_two_reports_completed_failed_not_started() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let s1 = src_dir.join("1.txt");
        let s2 = src_dir.join("2.txt");
        let s3 = src_dir.join("3.txt");
        std::fs::write(&s1, b"new-1").unwrap();
        std::fs::write(&s2, b"new-2").unwrap();
        std::fs::write(&s3, b"new-3").unwrap();

        let d1 = dst_dir.join("1.txt");
        let d2 = dst_dir.join("2.txt");
        let d3 = dst_dir.join("3.txt");
        std::fs::write(&d1, b"old-1").unwrap();
        std::fs::write(&d2, b"old-2").unwrap();
        std::fs::write(&d3, b"old-3").unwrap();

        let mut backend = mock();
        backend.machine_hosts.insert(
            Some("devbox".into()),
            remote_host(
                11,
                Fault::FailSecondFileMidWrite,
                Arc::new(AtomicUsize::new(0)),
            ),
        );

        let s1_s = s1.to_string_lossy().into_owned();
        let s2_s = s2.to_string_lossy().into_owned();
        let s3_s = s3.to_string_lossy().into_owned();
        let dst_s = format!("devbox:{}", dst_dir.display());

        let out = execute(
            cli(&["lyrel", "cp", "--json", &s1_s, &s2_s, &s3_s, &dst_s]),
            &Context::default(),
            &mut backend,
        )
        .unwrap();

        match out {
            Outcome::Exit(code, r) => {
                assert_ne!(code, 0);
                assert_eq!(r.json["files"][0]["outcome"], "completed");
                assert_eq!(r.json["files"][1]["outcome"], "failed");
                assert_eq!(r.json["files"][2]["outcome"], "not_started");
                assert!(r.human.contains("completed"));
                assert!(r.human.contains("failed"));
                assert!(r.human.contains("not_started"));
            }
            Outcome::Report(r) => panic!("interrupted batch must exit non-zero: {}", r.human),
        }

        assert_eq!(std::fs::read(&d1).unwrap(), b"new-1");
        assert_eq!(std::fs::read(&d2).unwrap(), b"old-2");
        assert_eq!(std::fs::read(&d3).unwrap(), b"old-3");
    }

    #[test]
    fn cp_lost_commit_ack_reports_result_unknown_and_verifies_after_reconnect() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let s1 = src_dir.join("1.txt");
        let s2 = src_dir.join("2.txt");
        let s3 = src_dir.join("3.txt");
        std::fs::write(&s1, b"new-1").unwrap();
        std::fs::write(&s2, b"new-2").unwrap();
        std::fs::write(&s3, b"new-3").unwrap();

        let d2 = dst_dir.join("2.txt");
        std::fs::write(&d2, b"old-2").unwrap();

        // Case A: remote rename actually applied -> verify skips retransmit.
        let reconnect_commits = Arc::new(AtomicUsize::new(0));
        let mut backend = mock();
        backend.machine_hosts.insert(
            Some("devbox".into()),
            remote_host(
                12,
                Fault::LostCommitAckAppliedSecondFile,
                Arc::new(AtomicUsize::new(0)),
            ),
        );
        backend.reconnect_hosts.insert(
            Some("devbox".into()),
            VecDeque::from([Ok(remote_host(
                12,
                Fault::None,
                Arc::clone(&reconnect_commits),
            ))]),
        );

        let s1_s = s1.to_string_lossy().into_owned();
        let s2_s = s2.to_string_lossy().into_owned();
        let s3_s = s3.to_string_lossy().into_owned();
        let dst_s = format!("devbox:{}", dst_dir.display());

        let out = execute(
            cli(&["lyrel", "cp", "--json", &s1_s, &s2_s, &s3_s, &dst_s]),
            &Context::default(),
            &mut backend,
        )
        .unwrap();

        match out {
            Outcome::Exit(code, r) => {
                assert_ne!(code, 0);
                assert_eq!(r.json["files"][0]["outcome"], "completed");
                assert_eq!(r.json["files"][1]["outcome"], "result_unknown");
                assert_eq!(r.json["files"][2]["outcome"], "not_started");
                assert_eq!(
                    r.json["verifications"][0]["verification"]["status"],
                    "already_applied"
                );
                assert_eq!(r.json["verifications"][0]["retransmitted"], false);
            }
            Outcome::Report(r) => panic!("expected Exit(1): {}", r.human),
        }
        assert_eq!(reconnect_commits.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&d2).unwrap(), b"new-2");

        // Case B: remote rename did NOT apply -> verify detects mismatch and retransmits.
        std::fs::write(&d2, b"old-2").unwrap();
        let reconnect_commits_b = Arc::new(AtomicUsize::new(0));
        let mut backend_b = mock();
        backend_b.machine_hosts.insert(
            Some("devbox".into()),
            remote_host(
                13,
                Fault::LostCommitAckNotAppliedSecondFile,
                Arc::new(AtomicUsize::new(0)),
            ),
        );
        backend_b.reconnect_hosts.insert(
            Some("devbox".into()),
            VecDeque::from([Ok(remote_host(
                13,
                Fault::None,
                Arc::clone(&reconnect_commits_b),
            ))]),
        );

        let out_b = execute(
            cli(&["lyrel", "cp", "--json", &s1_s, &s2_s, &s3_s, &dst_s]),
            &Context::default(),
            &mut backend_b,
        )
        .unwrap();

        match out_b {
            Outcome::Exit(code, r) => {
                assert_ne!(code, 0);
                assert_eq!(r.json["files"][1]["outcome"], "result_unknown");
                assert_eq!(
                    r.json["verifications"][0]["verification"]["status"],
                    "needs_retransmit"
                );
                assert_eq!(r.json["verifications"][0]["retransmitted"], true);
                assert_eq!(r.json["verifications"][0]["retry_outcome"], "completed");
            }
            Outcome::Report(r) => panic!("expected Exit(1): {}", r.human),
        }
        assert_eq!(reconnect_commits_b.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&d2).unwrap(), b"new-2");
    }
}
