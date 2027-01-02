//! Unified `git` CLI runner enforcing `shell: false`, `GIT_OPTIONAL_LOCKS=0`, and `LC_ALL=C`.
//!
//! All repository queries, ref updates, ignore checks, and worktree mutations in `lyrel-daemon`
//! route through this module so behavior matches the host Git installation (hooks, credential
//! helpers, SSH signing, `core.fsmonitor`, etc.) without spawning an intermediate shell.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

/// Prefix for Lyrel kept-commit refs written before removing any managed worktree.
pub const LYREL_KEPT_COMMITS_PREFIX: &str = "refs/lyrel/kept-commits/";

/// Legacy Paseo kept-commit ref prefix recognized during recovery inspection and restore.
pub const PASEO_KEPT_COMMITS_PREFIX: &str = "refs/paseo/kept-commits/";

/// Default timeout for standard git CLI invocations.
pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum captured stdout/stderr bytes per stream for safety.
const MAX_STREAM_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

/// Output captured from a `git` CLI invocation.
#[derive(Debug, Clone)]
pub struct GitOutput {
    /// Process exit status.
    pub status: ExitStatus,
    /// Captured standard output bytes.
    pub stdout: Vec<u8>,
    /// Captured standard error bytes.
    pub stderr: Vec<u8>,
}

impl GitOutput {
    /// Returns `true` if git exited with status 0.
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// Returns exit code, if available.
    pub fn exit_code(&self) -> Option<i32> {
        self.status.code()
    }

    /// Lossily decodes stdout as UTF-8.
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Lossily decodes stderr as UTF-8.
    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Errors produced by [`run_git`] and higher-level git helpers.
#[derive(Debug, Error)]
pub enum GitError {
    /// Failed to spawn `git` executable.
    #[error("failed to execute git: {0}")]
    Spawn(#[from] std::io::Error),
    /// `git` exceeded its configured timeout and was killed.
    #[error("git command timed out after {timeout_ms}ms: {args}")]
    Timeout {
        /// Timeout threshold in milliseconds.
        timeout_ms: u64,
        /// Rendered argument list.
        args: String,
    },
    /// `git` exited with a non-zero status.
    #[error("git failed (exit {code:?}): {stderr}")]
    CommandFailed {
        /// Exit code when available.
        code: Option<i32>,
        /// Trimmed stderr output.
        stderr: String,
        /// Full captured output.
        stdout: Vec<u8>,
    },
}

/// Options controlling a single `git` invocation.
#[derive(Debug, Clone, Default)]
pub struct GitRunOptions<'a> {
    /// Optional working directory (`Command::current_dir`).
    pub cwd: Option<&'a Path>,
    /// Optional bytes written to stdin before closing it.
    pub stdin: Option<&'a [u8]>,
    /// Optional timeout override; defaults to [`DEFAULT_GIT_TIMEOUT`].
    pub timeout: Option<Duration>,
    /// Optional `-c key=value` config overrides injected before the subcommand.
    pub config_overrides: &'a [(&'a str, &'a str)],
}

/// Resolves the fastest real `git` executable path (bypassing Windows Scoop/cmd/bin wrapper
/// shims when `ucrt64\bin\git.exe` or `mingw64\bin\git.exe` is directly available), falling back
/// cleanly to `"git"` when not applicable or when custom `GIT_EXEC_PATH` is configured.
pub fn resolved_git_executable() -> &'static Path {
    use std::sync::OnceLock;
    static GIT_EXE: OnceLock<PathBuf> = OnceLock::new();
    GIT_EXE
        .get_or_init(|| {
            #[cfg(windows)]
            {
                if std::env::var_os("GIT_EXEC_PATH").is_none()
                    && let Some(found) = find_windows_direct_git()
                {
                    return found;
                }
            }
            PathBuf::from("git")
        })
        .as_path()
}

#[cfg(windows)]
fn find_windows_direct_git() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("git.exe");
        if !candidate.is_file() {
            continue;
        }
        let lower = candidate.to_string_lossy().to_ascii_lowercase();
        // Direct ucrt64/mingw64 binary already optimal.
        if lower.contains("\\ucrt64\\bin\\git.exe") || lower.contains("\\mingw64\\bin\\git.exe") {
            return Some(candidate);
        }
        // Scoop shim layout: <scoop>\shims\git.exe -> <scoop>\apps\git\current\{ucrt64,mingw64}\bin\git.exe
        if let Some(pos) = lower.find("\\shims\\git.exe") {
            let scoop_root = PathBuf::from(&candidate.to_string_lossy()[..pos]);
            for rel in [
                "apps\\git\\current\\ucrt64\\bin\\git.exe",
                "apps\\git\\current\\mingw64\\bin\\git.exe",
            ] {
                let direct = scoop_root.join(rel);
                if direct.is_file() {
                    return Some(direct);
                }
            }
        }
        // Git for Windows layout: <root>\{cmd,bin}\git.exe -> <root>\{ucrt64,mingw64}\bin\git.exe
        if let Some(parent) = dir.parent() {
            for rel in ["ucrt64\\bin\\git.exe", "mingw64\\bin\\git.exe"] {
                let direct = parent.join(rel);
                if direct.is_file() {
                    return Some(direct);
                }
            }
        }
        return Some(candidate);
    }
    None
}

/// Runs `git` with `shell: false`, `GIT_OPTIONAL_LOCKS=0`, `LC_ALL=C`, and `GIT_TERMINAL_PROMPT=0`.
pub fn run_git<I, S>(args: I, opts: GitRunOptions<'_>) -> Result<GitOutput, GitError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut cmd = Command::new(resolved_git_executable());
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");

    for (key, value) in opts.config_overrides {
        cmd.arg("-c").arg(format!("{key}={value}"));
    }
    let collected_args: Vec<std::ffi::OsString> = args
        .into_iter()
        .map(|s| s.as_ref().to_os_string())
        .collect();
    cmd.args(&collected_args);

    if let Some(cwd) = opts.cwd {
        cmd.current_dir(cwd);
    }

    cmd.stdin(if opts.stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn()?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || read_bounded(stdout_pipe, MAX_STREAM_CAPTURE_BYTES));
    let stderr_handle = thread::spawn(move || read_bounded(stderr_pipe, MAX_STREAM_CAPTURE_BYTES));

    if let Some(data) = opts.stdin
        && let Some(mut stdin_pipe) = child.stdin.take()
    {
        let _ = stdin_pipe.write_all(data);
        let _ = stdin_pipe.flush();
        drop(stdin_pipe);
    }

    let timeout = opts.timeout.unwrap_or(DEFAULT_GIT_TIMEOUT);
    let start = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(s) => break s,
            None => {
                if start.elapsed() >= timeout {
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                        let pid = child.id();
                        let _ = Command::new("taskkill.exe")
                            .args(["/PID", &pid.to_string(), "/T", "/F"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .creation_flags(CREATE_NO_WINDOW)
                            .status();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    let rendered = collected_args
                        .iter()
                        .map(|a| a.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join(" ");
                    return Err(GitError::Timeout {
                        timeout_ms: timeout.as_millis() as u64,
                        args: rendered,
                    });
                }
                let elapsed = start.elapsed();
                let wait = if elapsed < Duration::from_millis(20) {
                    Duration::from_millis(1)
                } else if elapsed < Duration::from_millis(100) {
                    Duration::from_millis(2)
                } else {
                    Duration::from_millis(5)
                };
                thread::sleep(wait);
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    Ok(GitOutput {
        status,
        stdout,
        stderr,
    })
}

/// Runs `git` and returns [`GitError::CommandFailed`] if exit status is non-zero.
pub fn run_git_checked<I, S>(args: I, opts: GitRunOptions<'_>) -> Result<GitOutput, GitError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let out = run_git(args, opts)?;
    if !out.success() {
        return Err(GitError::CommandFailed {
            code: out.exit_code(),
            stderr: out.stderr_lossy().trim().to_owned(),
            stdout: out.stdout,
        });
    }
    Ok(out)
}

/// Safe config overrides used when inspecting untrusted repositories or `.worktreeinclude` paths.
pub const SAFE_INSPECT_CONFIG: &[(&str, &str)] = &[
    ("core.fsmonitor", "false"),
    ("safe.bareRepository", "explicit"),
];

/// Parsed entry from `git worktree list --porcelain -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeEntry {
    /// Absolute worktree path reported by Git.
    pub path: PathBuf,
    /// Checked-out commit SHA, when present.
    pub head: Option<String>,
    /// Short branch name (stripped of `refs/heads/`), or `None` when detached.
    pub branch: Option<String>,
    /// Full branch ref (e.g. `refs/heads/main`), when present.
    pub branch_ref: Option<String>,
    /// Whether this entry is a bare repository.
    pub bare: bool,
    /// Whether HEAD is detached.
    pub detached: bool,
    /// Whether the worktree is locked.
    pub locked: bool,
    /// Whether the worktree is prunable (directory missing on disk).
    pub prunable: bool,
}

/// Git classification of a directory on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDirectoryInfo {
    /// Repository working tree top-level (`--show-toplevel`).
    pub top_level: PathBuf,
    /// Worktree-specific git dir (`--absolute-git-dir`).
    pub git_dir: PathBuf,
    /// Common repository git dir (`--git-common-dir` resolved).
    pub git_common_dir: PathBuf,
    /// `true` when this directory is a linked worktree (`git_dir != git_common_dir`).
    pub is_linked_worktree: bool,
    /// Current branch name if not detached and not unborn.
    pub branch: Option<String>,
    /// Main repository root (parent of `.git` when non-bare).
    pub main_repo_root: Option<PathBuf>,
}

/// Inspects whether `dir` is inside a Git working tree and whether it is a linked worktree.
pub fn inspect_git_directory(dir: &Path) -> Option<GitDirectoryInfo> {
    let out = run_git(
        [
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--path-format=absolute",
            "--git-common-dir",
        ],
        GitRunOptions {
            cwd: Some(dir),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let text = out.stdout_lossy();
    let mut lines = text.lines();
    let top_level = PathBuf::from(lines.next()?.trim());
    let git_dir = PathBuf::from(lines.next()?.trim());
    let git_common_dir = PathBuf::from(lines.next()?.trim());

    let top_cmp = normalize_path_key(&top_level);
    let input_cmp = normalize_path_key(&crate::file_guard::resolve_best_effort(dir));
    // Only classify as checkout/worktree when dir itself is the worktree root.
    if top_cmp != input_cmp {
        return None;
    }

    let is_linked_worktree = normalize_path_key(&git_dir) != normalize_path_key(&git_common_dir);
    let branch = current_branch(&top_level);
    let main_repo_root = git_common_dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| *n == ".git")
        .and_then(|_| git_common_dir.parent().map(Path::to_path_buf));

    Some(GitDirectoryInfo {
        top_level,
        git_dir,
        git_common_dir,
        is_linked_worktree,
        branch,
        main_repo_root,
    })
}

/// Resolves the current checked-out short branch name, or `None` if detached/unborn/non-git.
pub fn current_branch(dir: &Path) -> Option<String> {
    let out = run_git(
        ["symbolic-ref", "--quiet", "--short", "HEAD"],
        GitRunOptions {
            cwd: Some(dir),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let s = out.stdout_lossy().trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

/// Resolves `HEAD` commit SHA.
///
/// Returns `Ok(None)` only for a genuinely unborn `HEAD` (`fatal: Needed a single revision`).
/// Real Git execution errors (spawn failure, timeout, corrupt repository, non-git dir) are
/// propagated as `Err(GitError)`.
pub fn head_commit(dir: &Path) -> Result<Option<String>, GitError> {
    let out = run_git(
        ["rev-parse", "--verify", "HEAD"],
        GitRunOptions {
            cwd: Some(dir),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    if out.success() {
        let sha = out.stdout_lossy().trim().to_owned();
        if is_commit_sha(&sha) {
            return Ok(Some(sha));
        }
        return Err(GitError::CommandFailed {
            code: out.exit_code(),
            stderr: format!("rev-parse HEAD returned non-SHA output: {sha}"),
            stdout: out.stdout,
        });
    }
    let stderr = out.stderr_lossy();
    if out.exit_code() == Some(128) && stderr.contains("Needed a single revision") {
        return Ok(None);
    }
    Err(GitError::CommandFailed {
        code: out.exit_code(),
        stderr: stderr.trim().to_owned(),
        stdout: out.stdout,
    })
}

/// Returns `true` if `s` is a valid 40- or 64-character lowercase/uppercase hex SHA.
pub fn is_commit_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Returns the worktree-specific git directory (`--absolute-git-dir`).
pub fn absolute_git_dir(dir: &Path) -> Result<PathBuf, GitError> {
    let out = run_git_checked(
        ["rev-parse", "--absolute-git-dir"],
        GitRunOptions {
            cwd: Some(dir),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    Ok(PathBuf::from(out.stdout_lossy().trim()))
}

/// Returns the resolved common git directory (`--path-format=absolute --git-common-dir`).
pub fn git_common_dir(dir: &Path) -> Result<PathBuf, GitError> {
    let out = run_git_checked(
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        GitRunOptions {
            cwd: Some(dir),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    Ok(PathBuf::from(out.stdout_lossy().trim()))
}

/// Returns `true` when `worktree.untrusted` is configured truthy in the repository.
pub fn is_worktree_untrusted(repo_root: &Path) -> bool {
    let Ok(out) = run_git(
        ["config", "--bool", "--get", "worktree.untrusted"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return false;
    };
    out.success() && out.stdout_lossy().trim().eq_ignore_ascii_case("true")
}

/// Lists all worktrees known to the repository using `git worktree list --porcelain -z`.
pub fn list_worktrees(repo_root: &Path) -> Result<Vec<GitWorktreeEntry>, GitError> {
    let out = run_git_checked(
        ["worktree", "list", "--porcelain", "-z"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    Ok(parse_worktree_list_porcelain_z(&out.stdout))
}

/// Parses NUL-delimited `git worktree list --porcelain -z` output.
pub fn parse_worktree_list_porcelain_z(bytes: &[u8]) -> Vec<GitWorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<GitWorktreeEntry> = None;

    for raw in bytes.split(|b| *b == 0) {
        if raw.is_empty() {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            continue;
        }
        let line = String::from_utf8_lossy(raw);
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            current = Some(GitWorktreeEntry {
                path: PathBuf::from(path),
                head: None,
                branch: None,
                branch_ref: None,
                bare: false,
                detached: false,
                locked: false,
                prunable: false,
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = Some(head.to_owned());
        } else if let Some(bref) = line.strip_prefix("branch ") {
            entry.branch_ref = Some(bref.to_owned());
            entry.branch = Some(bref.strip_prefix("refs/heads/").unwrap_or(bref).to_owned());
        } else if line == "bare" {
            entry.bare = true;
        } else if line == "detached" {
            entry.detached = true;
        } else if line == "locked" || line.starts_with("locked ") {
            entry.locked = true;
        } else if line == "prunable" || line.starts_with("prunable ") {
            entry.prunable = true;
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    entries
}

/// Validates a Git branch name using `git check-ref-format --branch`.
pub fn validate_branch_name(repo_root: &Path, name: &str) -> Result<bool, GitError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Ok(false);
    }
    let out = run_git(
        ["check-ref-format", "--branch", trimmed],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    Ok(out.success())
}

/// Lists local and remote branch suggestions for a repository.
pub fn list_branches(repo_root: &Path) -> Result<Vec<String>, GitError> {
    let out = run_git_checked(
        [
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes",
        ],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    let mut branches = Vec::new();
    for line in out.stdout_lossy().lines() {
        let b = line.trim();
        if !b.is_empty() && !b.ends_with("/HEAD") {
            branches.push(b.to_owned());
        }
    }
    Ok(branches)
}

/// Writes `refs/lyrel/kept-commits/<sha>` pointing at `<sha>` to prevent `git gc` reclamation.
pub fn update_kept_commit_ref(repo_root: &Path, sha: &str) -> Result<String, GitError> {
    let trimmed = sha.trim().to_ascii_lowercase();
    if !is_commit_sha(&trimmed) {
        return Err(GitError::CommandFailed {
            code: None,
            stderr: format!("invalid commit sha: {sha}"),
            stdout: Vec::new(),
        });
    }
    let ref_name = format!("{LYREL_KEPT_COMMITS_PREFIX}{trimmed}");
    run_git_checked(
        ["update-ref", &ref_name, &trimmed],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    Ok(ref_name)
}

/// Checks whether `sha` is pinned under `refs/lyrel/kept-commits/<sha>` or legacy
/// `refs/paseo/kept-commits/<sha>`.
pub fn find_kept_commit_ref(repo_root: &Path, sha: &str) -> Option<String> {
    let trimmed = sha.trim().to_ascii_lowercase();
    if !is_commit_sha(&trimmed) {
        return None;
    }
    for prefix in [LYREL_KEPT_COMMITS_PREFIX, PASEO_KEPT_COMMITS_PREFIX] {
        let ref_name = format!("{prefix}{trimmed}");
        if let Ok(out) = run_git(
            ["rev-parse", "--verify", "--quiet", &ref_name],
            GitRunOptions {
                cwd: Some(repo_root),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        ) && out.success()
        {
            return Some(ref_name);
        }
    }
    None
}

/// Checks whether `commit` object exists in `repo_root`.
pub fn commit_exists(repo_root: &Path, commit: &str) -> bool {
    let trimmed = commit.trim();
    if trimmed.is_empty() {
        return false;
    }
    let spec = format!("{trimmed}^{{commit}}");
    run_git(
        ["cat-file", "-e", &spec],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .is_ok_and(|out| out.success())
}

/// Checks whether a local branch `refs/heads/<branch>` exists.
pub fn local_branch_exists(repo_root: &Path, branch: &str) -> bool {
    let full = format!("refs/heads/{branch}");
    run_git(
        ["show-ref", "--verify", "--quiet", &full],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .is_ok_and(|out| out.success())
}

/// Normalizes a filesystem path into a comparison key (lowercasing on Windows).
pub fn normalize_path_key(path: &Path) -> String {
    let resolved = crate::file_guard::resolve_best_effort(path);
    let s = resolved.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn read_bounded<R: Read>(mut pipe: Option<R>, limit: usize) -> Vec<u8> {
    let Some(reader) = pipe.as_mut() else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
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
