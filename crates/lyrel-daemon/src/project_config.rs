//! Dual-layer project configuration (`lyrel.json` preferred, `paseo.json` fallback) with
//! symlink rejection, `256 KiB` size cap, optimistic concurrency (`expectedRevision`), and
//! `worktree.setup` / `worktree.teardown` command execution (`shell: false`).

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lyrel_protocol::project_config::{
    LEGACY_PROJECT_CONFIG_FILENAME, MAX_PROJECT_CONFIG_BYTES, MAX_TIMER_DELAY_MS,
    PROJECT_CONFIG_FILENAME, ProjectConfigNormalized, ProjectConfigRevision, ProjectConfigRpcError,
    ProjectConfigWire,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, run_git};

/// Default timeout for `worktree.teardown` commands when not specified (`30s`).
pub const DEFAULT_TEARDOWN_TIMEOUT_MS: u64 = 30_000;

/// Default timeout for `worktree.setup` commands (`5m`).
pub const DEFAULT_SETUP_TIMEOUT_MS: u64 = 5 * 60 * 1000;

/// Maximum captured stdout/stderr bytes per setup/teardown command (`64 KiB`).
const MAX_HOOK_OUTPUT_BYTES: usize = 64 * 1024;

/// Tolerance when comparing floating-point epoch millisecond timestamps for JSON round-trips.
const MTIME_EPSILON_MS: f64 = 0.001;

/// Result of reading a repository's project configuration.
#[derive(Debug, Clone)]
pub struct LoadedProjectConfig {
    /// Active config file path when present (`lyrel.json` or `paseo.json`).
    pub path: Option<PathBuf>,
    /// Active filename when present.
    pub filename: Option<&'static str>,
    /// Lossless raw configuration object when present.
    pub config: Option<ProjectConfigWire>,
    /// Normalized configuration when present.
    pub normalized: Option<ProjectConfigNormalized>,
    /// Optimistic concurrency revision token when present.
    pub revision: Option<ProjectConfigRevision>,
    /// Warnings emitted when soft-degrading malformed fields.
    pub warnings: Vec<String>,
    /// Whether the config file has uncommitted git modifications affecting worktree setup.
    pub has_uncommitted_worktree_setup_changes: bool,
}

/// Result of writing a repository's project configuration.
#[derive(Debug, Clone)]
pub struct SavedProjectConfig {
    /// File path written.
    pub path: PathBuf,
    /// Saved lossless raw configuration object.
    pub config: ProjectConfigWire,
    /// New file revision token after atomic write.
    pub revision: ProjectConfigRevision,
    /// Whether the saved config file has uncommitted git modifications.
    pub has_uncommitted_worktree_setup_changes: bool,
}

/// Result of executing one `worktree.setup` or `worktree.teardown` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookCommandResult {
    /// Raw command string as configured.
    pub command: String,
    /// `true` when exited with status 0 and did not time out.
    pub ok: bool,
    /// Process exit code, if exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// `true` when killed due to timeout.
    pub timed_out: bool,
    /// Bounded captured stdout text.
    pub stdout: String,
    /// Bounded captured stderr text.
    pub stderr: String,
}

/// Resolves the active config file (`lyrel.json` preferred, `paseo.json` fallback).
pub fn resolve_active_config_file(repo_root: &Path) -> Option<(PathBuf, &'static str)> {
    for name in [PROJECT_CONFIG_FILENAME, LEGACY_PROJECT_CONFIG_FILENAME] {
        let candidate = repo_root.join(name);
        if fs::symlink_metadata(&candidate).is_ok() {
            return Some((candidate, name));
        }
    }
    None
}

/// Reads and normalizes `lyrel.json` (falling back to `paseo.json`).
///
/// Rejects symlinks, non-regular files, and files exceeding `256 KiB` with `InvalidProjectConfig`.
pub fn read_project_config(repo_root: &Path) -> Result<LoadedProjectConfig, ProjectConfigRpcError> {
    if !repo_root.is_dir() {
        return Err(ProjectConfigRpcError::ProjectNotFound);
    }

    let Some((path, filename)) = resolve_active_config_file(repo_root) else {
        return Ok(LoadedProjectConfig {
            path: None,
            filename: None,
            config: None,
            normalized: None,
            revision: None,
            warnings: Vec::new(),
            has_uncommitted_worktree_setup_changes: false,
        });
    };

    let (meta, revision) = stat_regular_config(&path)?;
    if meta.len() > MAX_PROJECT_CONFIG_BYTES as u64 {
        return Err(ProjectConfigRpcError::InvalidProjectConfig);
    }

    let bytes = read_bounded_bytes(&path, MAX_PROJECT_CONFIG_BYTES)
        .map_err(|_| ProjectConfigRpcError::InvalidProjectConfig)?;
    let wire: ProjectConfigWire =
        serde_json::from_slice(&bytes).map_err(|_| ProjectConfigRpcError::InvalidProjectConfig)?;
    let (normalized, raw_warnings) = wire.normalize();
    let warnings = raw_warnings
        .into_iter()
        .map(|w| format!("{}: {}", w.path, w.reason))
        .collect();
    let has_uncommitted = has_uncommitted_config_changes(repo_root, filename);

    Ok(LoadedProjectConfig {
        path: Some(path),
        filename: Some(filename),
        config: Some(wire),
        normalized: Some(normalized),
        revision: Some(revision),
        warnings,
        has_uncommitted_worktree_setup_changes: has_uncommitted,
    })
}

/// Atomically writes project configuration enforcing optimistic locking (`expected_revision`),
/// symlink rejection, and the `256 KiB` size limit.
pub fn write_project_config(
    repo_root: &Path,
    config: &ProjectConfigWire,
    expected_revision: Option<&ProjectConfigRevision>,
) -> Result<SavedProjectConfig, ProjectConfigRpcError> {
    if !repo_root.is_dir() {
        return Err(ProjectConfigRpcError::ProjectNotFound);
    }

    let (target_path, filename) = resolve_active_config_file(repo_root).unwrap_or_else(|| {
        (
            repo_root.join(PROJECT_CONFIG_FILENAME),
            PROJECT_CONFIG_FILENAME,
        )
    });

    let current_stat = match fs::symlink_metadata(&target_path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(ProjectConfigRpcError::InvalidProjectConfig);
            }
            Some(revision_from_metadata(&meta))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(ProjectConfigRpcError::WriteFailed),
    };

    match (expected_revision, &current_stat) {
        (None, Some(cur)) => {
            return Err(ProjectConfigRpcError::StaleProjectConfig {
                current_revision: Some(cur.clone()),
            });
        }
        (Some(_), None) => {
            return Err(ProjectConfigRpcError::StaleProjectConfig {
                current_revision: None,
            });
        }
        (Some(expected), Some(cur)) if !revisions_match(expected, cur) => {
            return Err(ProjectConfigRpcError::StaleProjectConfig {
                current_revision: Some(cur.clone()),
            });
        }
        _ => {}
    }

    let mut serialized = serde_json::to_vec_pretty(config)
        .map_err(|_| ProjectConfigRpcError::InvalidProjectConfig)?;
    serialized.push(b'\n');
    if serialized.len() > MAX_PROJECT_CONFIG_BYTES {
        return Err(ProjectConfigRpcError::InvalidProjectConfig);
    }

    write_regular_atomic_no_follow(&target_path, &serialized)
        .map_err(|_| ProjectConfigRpcError::WriteFailed)?;

    let (_, new_revision) = stat_regular_config(&target_path)?;
    let has_uncommitted = has_uncommitted_config_changes(repo_root, filename);

    Ok(SavedProjectConfig {
        path: target_path,
        config: config.clone(),
        revision: new_revision,
        has_uncommitted_worktree_setup_changes: has_uncommitted,
    })
}

/// Runs `worktree.setup` commands sequentially inside `worktree_path`.
pub fn run_worktree_setup_commands(
    repo_root: &Path,
    worktree_path: &Path,
    workspace_id: &str,
) -> Vec<HookCommandResult> {
    let Ok(loaded) = read_project_config(repo_root) else {
        return Vec::new();
    };
    let Some(wt) = loaded.normalized.and_then(|n| n.worktree) else {
        return Vec::new();
    };
    if wt.setup.is_empty() {
        return Vec::new();
    }
    let timeout = Duration::from_millis(DEFAULT_SETUP_TIMEOUT_MS);
    run_hook_commands(&wt.setup, repo_root, worktree_path, workspace_id, timeout)
}

/// Runs `worktree.teardown` commands sequentially inside `worktree_path`, honoring
/// `worktree.teardownTimeoutMs` (capped at `MAX_TIMER_DELAY_MS = 2_147_483_647ms`).
pub fn run_worktree_teardown_commands(
    repo_root: &Path,
    worktree_path: &Path,
    workspace_id: &str,
) -> Vec<HookCommandResult> {
    let Ok(loaded) = read_project_config(repo_root) else {
        return Vec::new();
    };
    let Some(wt) = loaded.normalized.and_then(|n| n.worktree) else {
        return Vec::new();
    };
    if wt.teardown.is_empty() {
        return Vec::new();
    }
    let ms = wt
        .teardown_timeout_ms
        .unwrap_or(DEFAULT_TEARDOWN_TIMEOUT_MS)
        .clamp(1, MAX_TIMER_DELAY_MS);
    run_hook_commands(
        &wt.teardown,
        repo_root,
        worktree_path,
        workspace_id,
        Duration::from_millis(ms),
    )
}

/// Executes lifecycle commands directly (`shell: false`) with bounded timeout and output capture.
pub fn run_hook_commands(
    commands: &[String],
    repo_root: &Path,
    worktree_path: &Path,
    workspace_id: &str,
    timeout: Duration,
) -> Vec<HookCommandResult> {
    let mut results = Vec::with_capacity(commands.len());
    for raw in commands {
        let res = run_single_hook_command(raw, repo_root, worktree_path, workspace_id, timeout);
        let failed = !res.ok;
        results.push(res);
        if failed {
            break;
        }
    }
    results
}

fn run_single_hook_command(
    raw: &str,
    repo_root: &Path,
    worktree_path: &Path,
    workspace_id: &str,
    timeout: Duration,
) -> HookCommandResult {
    let argv = split_command_argv(raw);
    let Some((program, args)) = argv.split_first() else {
        return HookCommandResult {
            command: raw.to_owned(),
            ok: false,
            exit_code: None,
            timed_out: false,
            stdout: String::new(),
            stderr: "empty command".to_owned(),
        };
    };

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(worktree_path)
        .env("LYREL_WORKTREE_PATH", worktree_path)
        .env("LYREL_REPO_ROOT", repo_root)
        .env("LYREL_WORKSPACE_ID", workspace_id)
        .env("PASEO_WORKTREE_PATH", worktree_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return HookCommandResult {
                command: raw.to_owned(),
                ok: false,
                exit_code: None,
                timed_out: false,
                stdout: String::new(),
                stderr: err.to_string(),
            };
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_t = thread::spawn(move || read_pipe_bounded(stdout_pipe, MAX_HOOK_OUTPUT_BYTES));
    let stderr_t = thread::spawn(move || read_pipe_bounded(stderr_pipe, MAX_HOOK_OUTPUT_BYTES));

    let deadline = timeout.min(Duration::from_millis(MAX_TIMER_DELAY_MS));
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {
                if start.elapsed() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break None,
        }
    };

    let stdout = stdout_t.join().unwrap_or_default();
    let stderr = stderr_t.join().unwrap_or_default();
    let exit_code = status.and_then(|s| s.code());
    let ok = !timed_out && status.is_some_and(|s| s.success());

    HookCommandResult {
        command: raw.to_owned(),
        ok,
        exit_code,
        timed_out,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

/// Splits a command string into argv tokens respecting quotes (`shell: false`).
///
/// On Windows, backslashes are preserved literally unless escaping `"` or `\` before `"`, so
/// absolute Windows paths like `C:\Tools\script.exe` round-trip intact.
pub fn split_command_argv(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut token_started = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\'
                && let Some(&next) = chars.peek()
                && (next == '"' || next == '\\' || (!cfg!(windows) && (next == '$' || next == '`')))
            {
                current.push(chars.next().unwrap_or(ch));
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                token_started = true;
            }
            '"' => {
                in_double = true;
                token_started = true;
            }
            '\\' if !cfg!(windows) => {
                token_started = true;
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() => {
                if token_started {
                    args.push(std::mem::take(&mut current));
                    token_started = false;
                }
            }
            c => {
                token_started = true;
                current.push(c);
            }
        }
    }
    if token_started {
        args.push(current);
    }
    args
}

fn stat_regular_config(
    path: &Path,
) -> Result<(fs::Metadata, ProjectConfigRevision), ProjectConfigRpcError> {
    let meta =
        fs::symlink_metadata(path).map_err(|_| ProjectConfigRpcError::InvalidProjectConfig)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(ProjectConfigRpcError::InvalidProjectConfig);
    }
    let rev = revision_from_metadata(&meta);
    Ok((meta, rev))
}

fn revision_from_metadata(meta: &fs::Metadata) -> ProjectConfigRevision {
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0)
        });
    ProjectConfigRevision {
        mtime_ms,
        size: meta.len(),
    }
}

fn revisions_match(expected: &ProjectConfigRevision, actual: &ProjectConfigRevision) -> bool {
    expected.size == actual.size && (expected.mtime_ms - actual.mtime_ms).abs() <= MTIME_EPSILON_MS
}

fn read_bounded_bytes(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "project config exceeds 256 KiB limit",
        ));
    }
    Ok(buf)
}

/// Atomically writes `data` to `target_path` without following a symlink at the destination.
fn write_regular_atomic_no_follow(target_path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| PROJECT_CONFIG_FILENAME.to_owned());
    let temp_path = parent.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4()
    ));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let write_res = (|| -> io::Result<()> {
        let mut f = opts.open(&temp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    // Re-check destination is not a symlink right before rename.
    if let Ok(meta) = fs::symlink_metadata(target_path)
        && (is_symlink_or_reparse(&meta) || !meta.is_file())
    {
        let _ = fs::remove_file(&temp_path);
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to overwrite symlink or non-regular project config",
        ));
    }

    let rename_res = rename_with_retry(&temp_path, target_path);
    if let Err(err) = rename_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }
    Ok(())
}

fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if cfg!(windows)
                    && crate::atomic_fs::is_retryable_windows_error(&err)
                    && start.elapsed() < crate::atomic_fs::ATOMIC_RETRY_BUDGET
                {
                    thread::sleep(crate::atomic_fs::ATOMIC_RETRY_STEP);
                    continue;
                }
                return Err(err);
            }
        }
    }
}

fn has_uncommitted_config_changes(repo_root: &Path, filename: &str) -> bool {
    let Ok(out) = run_git(
        ["status", "--porcelain", "--", &format!("./{filename}")],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return false;
    };
    out.success() && !out.stdout_lossy().trim().is_empty()
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn read_pipe_bounded<R: Read>(mut pipe: Option<R>, limit: usize) -> Vec<u8> {
    let Some(reader) = pipe.as_mut() else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let take = n.min(limit - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            Err(_) => break,
        }
    }
    buf
}
