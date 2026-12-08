use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use lyrel_foundation::host::transfer::{
    BatchCopyReport, BatchTransferSummary, CancelToken, CopyOptions, CopyPair, FileTransferResult,
    PreflightConflict, TransferOutcome, UnknownVerification, copy_batch,
};
use lyrel_foundation::host::{Host, SharedHost};
use serde_json::{Value, json};

use crate::cli::CpArgs;
use crate::commands::{Outcome, Report};
use crate::runtime_client;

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
    runtime_dir: Option<&Path>,
    default_machine: Option<&str>,
    config_dir: Option<&str>,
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

    let source_host =
        runtime_client::host_for_machine(runtime_dir, source_machine.as_deref(), config_dir)?;
    let dest_host: SharedHost = if dest.machine == source_machine {
        source_host.clone()
    } else {
        runtime_client::host_for_machine(runtime_dir, dest.machine.as_deref(), config_dir)?
    };

    let resolved_dest_root = resolve_local_path(&*dest_host, &dest.path)?;
    let dest_ends_with_sep = dest.raw_path.ends_with('/') || dest.raw_path.ends_with('\\');
    let dest_meta = dest_host.stat(&resolved_dest_root);
    let dest_is_dir = dest_meta.as_ref().is_ok_and(|m| m.is_dir);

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
    let rt_dir = runtime_dir.map(Path::to_path_buf);
    let cfg_dir = config_dir.map(str::to_owned);
    let mut reconnect = || -> io::Result<SharedHost> {
        runtime_client::host_for_machine(
            rt_dir.as_deref(),
            dest_machine_for_reconnect.as_deref(),
            cfg_dir.as_deref(),
        )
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
                    "needs_retransmit (skipped)".to_string()
                }
            }
            UnknownVerification::Unverified { error } => {
                format!("unverified ({error})")
            }
        };
        lines.push(format!("  verify  {}: {detail}", record.destination));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_machine_prefix_handles_windows_drives_and_remote_prefixes() {
        assert_eq!(
            split_machine_prefix("C:\\work\\a.txt", None).unwrap(),
            (None, "C:\\work\\a.txt".into())
        );
        assert_eq!(
            split_machine_prefix("prod:/var/log/app.log", None).unwrap(),
            (Some("prod".into()), "/var/log/app.log".into())
        );
        assert_eq!(
            split_machine_prefix("/tmp/local.txt", Some("dev")).unwrap(),
            (Some("dev".into()), "/tmp/local.txt".into())
        );
        assert!(split_machine_prefix(":/missing", None).is_err());
        assert!(split_machine_prefix("prod:", None).is_err());
    }
}
