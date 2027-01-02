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
///
/// Reads `lyrel.json` / `paseo.json` from `worktree_path` first (matching the checked-out
/// base branch), falling back to `repo_root` when absent in `worktree_path`.
pub fn run_worktree_setup_commands(
    repo_root: &Path,
    worktree_path: &Path,
    workspace_id: &str,
) -> Vec<HookCommandResult> {
    let config_root = if resolve_active_config_file(worktree_path).is_some() {
        worktree_path
    } else {
        repo_root
    };
    let Ok(loaded) = read_project_config(config_root) else {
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
/// a single shared `worktree.teardownTimeoutMs` deadline across all commands
/// (capped at `MAX_TIMER_DELAY_MS = 2_147_483_647ms`).
pub fn run_worktree_teardown_commands(
    repo_root: &Path,
    worktree_path: &Path,
    workspace_id: &str,
) -> Vec<HookCommandResult> {
    let config_root = if resolve_active_config_file(worktree_path).is_some() {
        worktree_path
    } else {
        repo_root
    };
    let Ok(loaded) = read_project_config(config_root) else {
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
    run_hook_commands_with_shared_deadline(
        &wt.teardown,
        repo_root,
        worktree_path,
        workspace_id,
        Duration::from_millis(ms),
    )
}

/// Executes lifecycle commands directly (`shell: false`) with bounded per-command timeout
/// and output capture.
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

fn run_hook_commands_with_shared_deadline(
    commands: &[String],
    repo_root: &Path,
    worktree_path: &Path,
    workspace_id: &str,
    total_timeout: Duration,
) -> Vec<HookCommandResult> {
    let start = Instant::now();
    let total = total_timeout.min(Duration::from_millis(MAX_TIMER_DELAY_MS));
    let mut results = Vec::with_capacity(commands.len());
    for raw in commands {
        let elapsed = start.elapsed();
        if elapsed >= total {
            results.push(HookCommandResult {
                command: raw.to_owned(),
                ok: false,
                exit_code: None,
                timed_out: true,
                stdout: String::new(),
                stderr: format!("teardown timeout of {}ms exceeded", total.as_millis()),
            });
            break;
        }
        let remaining = total.saturating_sub(elapsed);
        let res = run_single_hook_command(raw, repo_root, worktree_path, workspace_id, remaining);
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

    let resolved_program = resolve_command_program(program, worktree_path);
    let branch_name = crate::git_cli::current_branch(worktree_path);

    let mut cmd = Command::new(&resolved_program);
    cmd.args(args)
        .current_dir(worktree_path)
        .env("LYREL_WORKTREE_PATH", worktree_path)
        .env("LYREL_REPO_ROOT", repo_root)
        .env("LYREL_SOURCE_CHECKOUT_PATH", repo_root)
        .env("LYREL_WORKSPACE_ID", workspace_id)
        .env("PASEO_WORKTREE_PATH", worktree_path)
        .env("PASEO_SOURCE_CHECKOUT_PATH", repo_root)
        .env("PASEO_ROOT_PATH", repo_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ref branch) = branch_name {
        cmd.env("LYREL_BRANCH_NAME", branch)
            .env("PASEO_BRANCH_NAME", branch);
    }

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

/// Resolves an executable program path for `shell: false` execution across platforms.
///
/// On Windows, `CreateProcessW` ignores `PATHEXT` for bare command names like `npm` or `pnpm`
/// (which resolve to `.cmd` wrappers) and resolves relative paths against the daemon's CWD
/// rather than `cmd.current_dir(cwd)`. This helper resolves relative paths against `cwd` and
/// probes runnable `PATHEXT` extensions (`.exe`, `.com`, `.cmd`, `.bat`) along `PATH` while
/// skipping extensionless POSIX shell shims (such as `node_modules/.bin/vite`).
pub fn resolve_command_program(program: &str, cwd: &Path) -> String {
    resolve_command_program_with_env(
        program,
        cwd,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("PATHEXT").as_deref(),
    )
}

fn resolve_command_program_with_env(
    program: &str,
    cwd: &Path,
    path_var: Option<&std::ffi::OsStr>,
    pathext_var: Option<&std::ffi::OsStr>,
) -> String {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return program.to_owned();
    }

    #[cfg(windows)]
    {
        resolve_windows_program(trimmed, cwd, path_var, pathext_var)
    }

    #[cfg(not(windows))]
    {
        let _ = (path_var, pathext_var);
        if trimmed.contains('/') && !Path::new(trimmed).is_absolute() {
            let candidate = cwd.join(trimmed);
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
        trimmed.to_owned()
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn windows_runnable_extensions(pathext_var: Option<&std::ffi::OsStr>) -> Vec<String> {
    const SUPPORTED: &[&str] = &[".exe", ".com", ".cmd", ".bat"];
    let raw = pathext_var
        .and_then(|v| v.to_str())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    let mut exts = Vec::new();
    for part in raw.split(';') {
        let norm = part.trim().to_ascii_lowercase();
        if SUPPORTED.contains(&norm.as_str()) && !exts.contains(&norm) {
            exts.push(norm);
        }
    }
    if exts.is_empty() {
        for ext in SUPPORTED {
            exts.push((*ext).to_owned());
        }
    }
    exts
}

#[cfg_attr(not(windows), allow(dead_code))]
fn has_windows_runnable_extension(name: &str, runnable_exts: &[String]) -> bool {
    let lower = name.to_ascii_lowercase();
    runnable_exts.iter().any(|ext| lower.ends_with(ext))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn probe_windows_candidate(base: &Path, runnable_exts: &[String]) -> Option<PathBuf> {
    let base_str = base.to_string_lossy();
    if has_windows_runnable_extension(&base_str, runnable_exts) {
        if base.is_file() {
            return Some(base.to_path_buf());
        }
        return None;
    }
    // Probe PATHEXT suffixes BEFORE checking extensionless file so `node_modules/.bin/vite`
    // resolves to `vite.cmd` rather than the POSIX sh script `vite` (which fails with os error 193).
    for ext in runnable_exts {
        let with_ext = PathBuf::from(format!("{base_str}{ext}"));
        if with_ext.is_file() {
            return Some(with_ext);
        }
    }
    if base.is_file() {
        return Some(base.to_path_buf());
    }
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
fn resolve_windows_program(
    program: &str,
    cwd: &Path,
    path_var: Option<&std::ffi::OsStr>,
    pathext_var: Option<&std::ffi::OsStr>,
) -> String {
    let runnable_exts = windows_runnable_extensions(pathext_var);
    let has_separator = program.contains('/')
        || program.contains('\\')
        || (program.len() >= 2 && program.as_bytes()[1] == b':');

    if has_separator {
        let base = if Path::new(program).is_absolute() {
            PathBuf::from(program)
        } else {
            cwd.join(program)
        };
        if let Some(found) = probe_windows_candidate(&base, &runnable_exts) {
            return found.to_string_lossy().into_owned();
        }
        return program.to_owned();
    }

    if let Some(path_os) = path_var {
        for dir in std::env::split_paths(path_os) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let base = dir.join(program);
            if let Some(found) = probe_windows_candidate(&base, &runnable_exts) {
                return found.to_string_lossy().into_owned();
            }
        }
    }

    program.to_owned()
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
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn write_and_read_project_config_enforces_expected_revision_and_preserves_fields() {
        let tmp = TempDir::new().expect("temp dir");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("mkdir repo");

        let cfg_v1: ProjectConfigWire = serde_json::from_value(json!({
            "worktree": {
                "setup": ["echo setup"],
                "teardown": ["echo teardown"],
                "teardownTimeoutMs": 12000,
                "servicePorts": { "range": "4100-4199" }
            },
            "scripts": {
                "dev": { "type": "service", "command": "npm run dev", "port": 4123, "customFlag": true }
            },
            "customTopLevel": { "keep": 1 }
        }))
        .expect("parse cfg_v1");

        // Writing with non-empty expectedRevision when file does not exist -> StaleProjectConfig.
        let stale_missing = write_project_config(
            &repo,
            &cfg_v1,
            Some(&ProjectConfigRevision {
                mtime_ms: 1.0,
                size: 10,
            }),
        )
        .expect_err("expected stale error when file missing");
        assert!(matches!(
            stale_missing,
            ProjectConfigRpcError::StaleProjectConfig {
                current_revision: None
            }
        ));

        // Initial write with expectedRevision = None succeeds.
        let saved1 = write_project_config(&repo, &cfg_v1, None).expect("save v1");
        assert!(saved1.path.ends_with("lyrel.json"));

        // Writing again with None fails as stale with current_revision.
        let stale_exists = write_project_config(&repo, &cfg_v1, None)
            .expect_err("expected stale error when file exists");
        assert!(matches!(
            stale_exists,
            ProjectConfigRpcError::StaleProjectConfig {
                current_revision: Some(_)
            }
        ));

        // Read back and verify lossless fields + normalized servicePorts / teardownTimeoutMs.
        let loaded = read_project_config(&repo).expect("read v1");
        let norm = loaded.normalized.expect("normalized");
        let wt = norm.worktree.expect("worktree");
        assert_eq!(wt.teardown_timeout_ms, Some(12000));
        assert_eq!(
            wt.service_ports.as_ref().and_then(|s| s.range.as_deref()),
            Some("4100-4199")
        );
        let wire = loaded.config.expect("wire");
        assert_eq!(
            wire.extra.get("customTopLevel"),
            Some(&json!({ "keep": 1 }))
        );

        // Save v2 with matching revision succeeds.
        let mut cfg_v2 = cfg_v1;
        cfg_v2
            .extra
            .insert("customTopLevel".to_owned(), json!({ "keep": "updated" }));
        let saved2 = write_project_config(&repo, &cfg_v2, Some(&saved1.revision)).expect("save v2");
        assert_ne!(saved2.revision.size, saved1.revision.size);
    }

    #[test]
    fn windows_command_resolution_picks_cmd_over_posix_shim_and_searches_path() {
        let tmp = TempDir::new().expect("temp dir");
        let cwd = tmp.path().join("worktree");
        let bin_dir = tmp.path().join("bin");
        let node_bin = cwd.join("node_modules").join(".bin");
        fs::create_dir_all(&bin_dir).expect("mkdir bin");
        fs::create_dir_all(&node_bin).expect("mkdir node_bin");

        // 1. Bare `npm` resolves to `npm.cmd` along PATH via PATHEXT.
        let npm_cmd = bin_dir.join("npm.cmd");
        fs::write(&npm_cmd, "@echo off\r\necho NPM_CMD:%*\r\n").expect("write npm.cmd");
        let path_env = std::env::join_paths([&bin_dir]).expect("join paths");
        let resolved_npm = resolve_windows_program(
            "npm",
            &cwd,
            Some(path_env.as_os_str()),
            Some(std::ffi::OsStr::new(".COM;.EXE;.BAT;.CMD")),
        );
        assert_eq!(PathBuf::from(&resolved_npm), npm_cmd);

        // 2. Relative `./node_modules/.bin/vite` picks `vite.cmd` rather than POSIX shell shim `vite`.
        let posix_shim = node_bin.join("vite");
        let vite_cmd = node_bin.join("vite.cmd");
        fs::write(&posix_shim, "#!/bin/sh\necho posix\n").expect("write shim");
        fs::write(&vite_cmd, "@echo off\r\necho VITE_CMD\r\n").expect("write vite.cmd");
        let resolved_vite = resolve_windows_program(
            "./node_modules/.bin/vite",
            &cwd,
            Some(path_env.as_os_str()),
            Some(std::ffi::OsStr::new(".COM;.EXE;.BAT;.CMD;.PS1")),
        );
        assert_eq!(PathBuf::from(&resolved_vite), vite_cmd);

        // 3. On Windows, executing a relative `.cmd` hook via run_worktree_setup_commands actually works.
        #[cfg(windows)]
        {
            fs::write(
                cwd.join("lyrel.json"),
                serde_json::to_vec(&json!({
                    "worktree": {
                        "setup": ["./node_modules/.bin/vite --port 5173"]
                    }
                }))
                .unwrap(),
            )
            .expect("write lyrel.json");
            let results = run_worktree_setup_commands(tmp.path(), &cwd, "ws_win_cmd");
            assert_eq!(results.len(), 1);
            assert!(results[0].ok, "cmd setup failed: {:?}", results[0]);
            assert!(results[0].stdout.contains("VITE_CMD"));
        }
    }

    #[test]
    fn setup_prefers_worktree_config_and_teardown_enforces_shared_deadline() {
        let tmp = TempDir::new().expect("temp dir");
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("wt");
        fs::create_dir_all(&repo).expect("mkdir repo");
        fs::create_dir_all(&wt).expect("mkdir wt");

        // Repo has one setup command; worktree overrides with its own (base-branch) lyrel.json.
        fs::write(
            repo.join("lyrel.json"),
            serde_json::to_vec(&json!({
                "worktree": { "setup": ["nonexistent_repo_cmd"] }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            wt.join("lyrel.json"),
            serde_json::to_vec(&json!({
                "worktree": {
                    "setup": ["git --version"],
                    "teardown": ["git --version", "git --version"],
                    "teardownTimeoutMs": 5000
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let setup_res = run_worktree_setup_commands(&repo, &wt, "ws_wt_cfg");
        assert_eq!(setup_res.len(), 1);
        assert!(
            setup_res[0].ok,
            "expected worktree lyrel.json to win: {:?}",
            setup_res
        );

        // Shared deadline expiration marks timeout cleanly without spawning past deadline.
        let timed_out = run_hook_commands_with_shared_deadline(
            &["git --version".to_owned()],
            &repo,
            &wt,
            "ws_wt_cfg",
            Duration::from_millis(0),
        );
        assert_eq!(timed_out.len(), 1);
        assert!(!timed_out[0].ok);
        assert!(timed_out[0].timed_out);
    }
}
