//! Detached versioned terminal-worker directory inspection and sidecar update coordination.

#![cfg(not(target_arch = "wasm32"))]

use crate::error::{CODE_DAEMON_MANAGER_ERROR, coded_error};

use super::managed_process::{probe_local_daemon, replace_on_version_mismatch};
use super::sidecar_locator::{normalize_version_str, resolve_sidecar_binary};
use super::{SidecarUpdateCoordinationDto, TerminalWorkerCopyDto, VersionReplaceResultDto};

const TERMINAL_WORKER_RESERVED_SUBDIRS: [&str; 2] = ["records", "sock"];

struct WorkerDirectoryInspection {
    root: std::path::PathBuf,
    copies: Vec<TerminalWorkerCopyDto>,
    stale_count: u32,
    uses_detached_launcher: bool,
}

fn inspect_terminal_worker_dir(home: &std::path::Path) -> WorkerDirectoryInspection {
    use std::collections::BTreeSet;

    let root = home.join("terminal-worker");
    let records_dir = root.join("records");
    let mut referenced_copy_names: BTreeSet<String> = BTreeSet::new();
    let mut active_record_count = 0usize;
    let mut all_active_copied = true;

    if let Ok(rd) = std::fs::read_dir(&records_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") || name.starts_with("closing-") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                active_record_count += 1;
                all_active_copied = false;
                continue;
            };
            active_record_count += 1;
            let copied = val
                .get("runtime")
                .and_then(|r| r.get("copied"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let copy_dir = val
                .get("runtime")
                .and_then(|r| r.get("copyDir"))
                .and_then(serde_json::Value::as_str);
            if !copied {
                all_active_copied = false;
            }
            if let Some(dir_str) = copy_dir
                && let Some(base) = std::path::Path::new(dir_str)
                    .file_name()
                    .and_then(|n| n.to_str())
            {
                referenced_copy_names.insert(base.to_owned());
            } else if copied {
                all_active_copied = false;
            }
        }
    }

    let mut copies = Vec::new();
    let mut stale_count = 0u32;
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    if let Ok(rd) = std::fs::read_dir(&root) {
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            if TERMINAL_WORKER_RESERVED_SUBDIRS.contains(&dir_name.as_str()) {
                continue;
            }
            let dir_path = entry.path();
            let executable_exists = dir_path.join(format!("lyrel{exe_suffix}")).is_file()
                || dir_path
                    .join(format!("lyrel-terminal-worker{exe_suffix}"))
                    .is_file();
            let has_shell_integration = dir_path.join("shell-integration").is_dir();
            let referenced_by_record = referenced_copy_names.contains(&dir_name);
            if !referenced_by_record {
                stale_count = stale_count.saturating_add(1);
            }
            copies.push(TerminalWorkerCopyDto {
                dir_name,
                path: dir_path.to_string_lossy().into_owned(),
                executable_exists,
                has_shell_integration,
                referenced_by_record,
            });
        }
    }
    copies.sort_by(|a, b| a.dir_name.cmp(&b.dir_name));

    let uses_detached_launcher = active_record_count == 0 || all_active_copied;
    WorkerDirectoryInspection {
        root,
        copies,
        stale_count,
        uses_detached_launcher,
    }
}

pub(crate) fn inspect_sidecar_update_coordination(
    home: &std::path::Path,
    expected_version: &str,
    explicit_sidecar_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
) -> Result<SidecarUpdateCoordinationDto, String> {
    let sidecar =
        resolve_sidecar_binary(expected_version, explicit_sidecar_path, bundle_dir_override);
    let running_daemon = probe_local_daemon(home)?;
    let workers = inspect_terminal_worker_dir(home);

    let running_matches = running_daemon
        .version
        .as_deref()
        .is_some_and(|v| normalize_version_str(v) == sidecar.expected_version);

    let (action, guidance) = if !sidecar.found {
        ("sidecarMissing", sidecar.guidance.clone())
    } else if !sidecar.version_matches {
        ("sidecarMismatch", sidecar.guidance.clone())
    } else if !running_daemon.found {
        (
            "startRequired",
            "Matching sidecar is ready and no daemon is running; start the managed daemon."
                .to_owned(),
        )
    } else if running_matches {
        (
            "ready",
            "Sidecar and running daemon match the expected version.".to_owned(),
        )
    } else if running_daemon.attach_only {
        (
            "attachOnlyWarning",
            format!(
                "Running external daemon ({}) differs from expected v{}; refusing automatic replacement. Restart the external daemon manually.",
                running_daemon.version.as_deref().unwrap_or("unknown"),
                sidecar.expected_version
            ),
        )
    } else if workers.uses_detached_launcher {
        (
            "replaceManaged",
            format!(
                "Managed daemon ({}) differs from bundled sidecar v{}; safe to replace with keepTerminals=true using detached versioned terminal workers.",
                running_daemon.version.as_deref().unwrap_or("unknown"),
                sidecar.expected_version
            ),
        )
    } else {
        (
            "replaceManaged",
            format!(
                "Managed daemon ({}) differs from bundled sidecar v{}, but at least one active terminal worker is not executing from a versioned copy; restart may lock or interrupt terminals.",
                running_daemon.version.as_deref().unwrap_or("unknown"),
                sidecar.expected_version
            ),
        )
    };

    let update_safe_without_locking = !running_daemon.found || workers.uses_detached_launcher;

    Ok(SidecarUpdateCoordinationDto {
        sidecar,
        running_daemon,
        action: action.to_owned(),
        update_safe_without_locking,
        terminal_worker_root: workers.root.to_string_lossy().into_owned(),
        active_worker_copies: workers.copies,
        stale_worker_copy_count: workers.stale_count,
        uses_detached_launcher: workers.uses_detached_launcher,
        guidance,
    })
}

pub(crate) fn prepare_managed_sidecar_update(
    home: &std::path::Path,
    expected_version: &str,
    explicit_sidecar_path: Option<&std::path::Path>,
    force: bool,
) -> Result<VersionReplaceResultDto, String> {
    let coord =
        inspect_sidecar_update_coordination(home, expected_version, explicit_sidecar_path, None)?;
    if !coord.sidecar.found {
        return Err(coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            coord.sidecar.guidance,
            false,
        ));
    }
    if !coord.sidecar.version_matches {
        return Err(coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            coord.sidecar.guidance,
            false,
        ));
    }
    if !coord.running_daemon.found {
        return Ok(VersionReplaceResultDto {
            action: "none".to_owned(),
            attach_only: false,
            message: "no running daemon found; matching sidecar ready to start".to_owned(),
        });
    }
    let running_ver = coord.running_daemon.version.as_deref().unwrap_or("unknown");
    replace_on_version_mismatch(home, running_ver, expected_version, force)
}
