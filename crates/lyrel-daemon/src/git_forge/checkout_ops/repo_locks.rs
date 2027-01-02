//! Repository-level async mutation locks and transient Git index lock retry helpers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};

use crate::file_guard::{CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard};
use crate::git_cli::{
    GitError, GitOutput, GitRunOptions, normalize_path_key, run_git, run_git_checked,
};

use super::CheckoutOpError;

/// Validates that `cwd` is an existing directory permitted by [`DaemonStateGuard`].
pub fn validate_checkout_cwd(
    raw_cwd: &str,
    file_guard: &DaemonStateGuard,
) -> Result<PathBuf, CheckoutOpError> {
    let trimmed = raw_cwd.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CheckoutOpError::new("invalid_directory", "cwd is required"));
    }
    let stripped = crate::worktrees::strip_verbatim_prefix(Path::new(trimmed));
    if file_guard.is_path_refused(&stripped, false) {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            DAEMON_STATE_ACCESS_MESSAGE,
        ));
    }
    if !stripped.is_dir() {
        return Err(CheckoutOpError::new(
            "invalid_directory",
            format!("directory does not exist: {trimmed}"),
        ));
    }
    Ok(crate::worktrees::strip_verbatim_prefix(
        &crate::file_guard::resolve_best_effort(&stripped),
    ))
}

static REPO_MUTATION_LOCKS: OnceLock<StdMutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

fn repo_mutation_locks() -> &'static StdMutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>> {
    REPO_MUTATION_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn repo_mutation_lock_key(cwd: &Path) -> String {
    let resolved = crate::git_meta::read_git_meta_readonly(cwd)
        .map(|meta| meta.topology.git_common_dir)
        .unwrap_or_else(|_| cwd.to_path_buf());
    normalize_path_key(&crate::worktrees::strip_verbatim_prefix(&resolved))
}

pub(crate) async fn lock_repo_mutation(
    cwd_raw: &str,
    guard: &DaemonStateGuard,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    let cwd = validate_checkout_cwd(cwd_raw, guard).ok()?;
    let key = repo_mutation_lock_key(&cwd);
    let mutex = {
        let mut map = repo_mutation_locks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            existing
        } else {
            let fresh = Arc::new(tokio::sync::Mutex::new(()));
            map.insert(key, Arc::downgrade(&fresh));
            fresh
        }
    };
    Some(mutex.lock_owned().await)
}

const GIT_INDEX_LOCK_RETRY_BACKOFF_MS: [u64; 4] = [120, 120, 120, 120];

fn is_transient_git_lock_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("index.lock")
        || lower.contains("another git process")
        || (lower.contains(".lock")
            && (lower.contains("file exists") || lower.contains("unable to create")))
}

fn is_transient_git_lock_error(err: &GitError) -> bool {
    match err {
        GitError::CommandFailed { stderr, stdout, .. } => {
            is_transient_git_lock_message(stderr)
                || is_transient_git_lock_message(&String::from_utf8_lossy(stdout))
        }
        _ => false,
    }
}

pub(crate) fn run_git_with_lock_retry<I, S>(
    args: I,
    opts: GitRunOptions<'_>,
) -> Result<GitOutput, GitError>
where
    I: IntoIterator<Item = S> + Clone,
    S: AsRef<std::ffi::OsStr>,
{
    let mut attempt = 0usize;
    loop {
        let out = run_git(args.clone(), opts.clone())?;
        if out.success()
            || attempt >= GIT_INDEX_LOCK_RETRY_BACKOFF_MS.len()
            || (!is_transient_git_lock_message(&out.stderr_lossy())
                && !is_transient_git_lock_message(&out.stdout_lossy()))
        {
            return Ok(out);
        }
        std::thread::sleep(std::time::Duration::from_millis(
            GIT_INDEX_LOCK_RETRY_BACKOFF_MS[attempt],
        ));
        attempt += 1;
    }
}

pub(crate) fn run_git_checked_with_lock_retry<I, S>(
    args: I,
    opts: GitRunOptions<'_>,
) -> Result<GitOutput, GitError>
where
    I: IntoIterator<Item = S> + Clone,
    S: AsRef<std::ffi::OsStr>,
{
    let mut attempt = 0usize;
    loop {
        match run_git_checked(args.clone(), opts.clone()) {
            Ok(out) => return Ok(out),
            Err(err)
                if attempt < GIT_INDEX_LOCK_RETRY_BACKOFF_MS.len()
                    && is_transient_git_lock_error(&err) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(
                    GIT_INDEX_LOCK_RETRY_BACKOFF_MS[attempt],
                ));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}
