//! Isolated temporary Git repository fixture helper for `nsh/test` integration tests.
//!
//! Strictly confined to `std::env::temp_dir()` directories prefixed with `lyrel-git-test-`,
//! uses `shell: false` on native targets, and returns `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`
//! on `wasm32` so app `nsh.json` capabilities stay minimal.

use nsh_core::prelude::*;

#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

/// Result describing a created temporary Git repository and optional external worktree.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TempGitRepoDto {
    /// Absolute path to the repository root inside the OS temp directory.
    pub repo_root: String,
    /// Absolute path to an isolated daemon home inside the same temp fixture directory.
    pub daemon_home: String,
    /// Absolute path to the pre-created external linked worktree (if requested).
    pub external_worktree_path: Option<String>,
    /// Branch checked out in the external linked worktree (if requested).
    pub external_branch: Option<String>,
}

/// Minimal temp-only Git fixture helper exposed for self-contained `nsh/test` E2E tests.
#[module]
pub struct TestGitFixture;

#[module]
impl TestGitFixture {
    /// Creates an isolated temp Git repo with an initial commit on `main`, optional extra branch,
    /// and optional external linked worktree (strictly under OS temp dir).
    pub fn create_temp_repo(
        extra_branch: Option<String>,
        external_worktree_branch: Option<String>,
    ) -> Result<TempGitRepoDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (extra_branch, external_worktree_branch);
            Err(feature_unavailable_error(
                "TestGitFixture.createTempRepo",
                "local git fixtures are unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let base = std::env::temp_dir()
                .join(format!("lyrel-git-test-{}", uuid::Uuid::new_v4().simple()));
            let repo = base.join("repo");
            let daemon_home = base.join("daemon-home");
            std::fs::create_dir_all(&repo).map_err(|e| format!("create temp repo dir: {e}"))?;
            std::fs::create_dir_all(&daemon_home)
                .map_err(|e| format!("create temp daemon home dir: {e}"))?;

            let seed = get_or_init_seed_repo()?;
            copy_dir_recursive(seed, &repo)?;

            if let Some(br) = extra_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if br.starts_with('-') {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("branch name must not start with '-': {br}"),
                        false,
                    ));
                }
                run_git(&repo, &["branch", "--", br, "main"])?;
            }

            let (external_worktree_path, external_branch) = if let Some(wt_br) =
                external_worktree_branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                if wt_br.starts_with('-') {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("branch name must not start with '-': {wt_br}"),
                        false,
                    ));
                }
                let ext_dir = base.join("external-wt");
                let ext_str = ext_dir.to_string_lossy().into_owned();
                run_git(
                    &repo,
                    &["worktree", "add", "-b", wt_br, "--", &ext_str, "main"],
                )?;
                (Some(ext_str), Some(wt_br.to_owned()))
            } else {
                (None, None)
            };

            Ok(TempGitRepoDto {
                repo_root: repo.to_string_lossy().into_owned(),
                daemon_home: daemon_home.to_string_lossy().into_owned(),
                external_worktree_path,
                external_branch,
            })
        }
    }

    /// Writes a file inside an isolated directory (e.g. to dirty a managed temp worktree).
    pub fn write_file(path: String, contents: String) -> Result<bool, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (path, contents);
            Err(feature_unavailable_error(
                "TestGitFixture.writeFile",
                "local filesystem writes are unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target = std::path::PathBuf::from(&path);
            if !is_safe_temp_target(&target) || is_symlink_or_reparse(&target) {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("refusing to write outside lyrel temp fixture: {path}"),
                    false,
                ));
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {e}"))?;
            }
            std::fs::write(&target, contents).map_err(|e| format!("write file: {e}"))?;
            Ok(true)
        }
    }

    /// Returns whether a filesystem path currently exists (useful for verifying external worktree preservation).
    pub fn path_exists(path: String) -> Result<bool, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            Err(feature_unavailable_error(
                "TestGitFixture.pathExists",
                "local filesystem checks are unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target = std::path::PathBuf::from(&path);
            if !is_safe_temp_target(&target) {
                return Ok(false);
            }
            Ok(target.exists())
        }
    }

    /// Removes a temp fixture directory strictly under OS temp dir and named `lyrel-git-test-*`.
    pub fn remove_temp_dir(path: String) -> Result<bool, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            Err(feature_unavailable_error(
                "TestGitFixture.removeTempDir",
                "local filesystem cleanup is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target = std::path::PathBuf::from(&path);
            if !is_safe_temp_target(&target) {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("refusing to remove outside lyrel temp fixture: {path}"),
                    false,
                ));
            }
            if let Ok(meta) = std::fs::symlink_metadata(&target) {
                if meta_is_symlink_or_reparse(&meta) {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("refusing to remove symlink target: {path}"),
                        false,
                    ));
                }
                // Remove the whole `lyrel-git-test-*` parent if caller passed `.../repo`.
                let cleanup_root = if target.file_name().and_then(|n| n.to_str()) == Some("repo") {
                    target.parent().unwrap_or(&target).to_path_buf()
                } else {
                    target
                };
                if is_safe_temp_target(&cleanup_root)
                    && let Ok(root_meta) = std::fs::symlink_metadata(&cleanup_root)
                    && !meta_is_symlink_or_reparse(&root_meta)
                {
                    let _ = std::fs::remove_dir_all(&cleanup_root);
                }
            }
            Ok(true)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn meta_is_symlink_or_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn is_symlink_or_reparse(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| meta_is_symlink_or_reparse(&m))
        .unwrap_or(false)
}

#[cfg(not(target_arch = "wasm32"))]
fn canonicalize_nearest_existing(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Some(canon);
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        suffix.push(name.to_os_string());
        let parent = cur.parent()?;
        if parent.as_os_str().is_empty() {
            return None;
        }
        if let Ok(mut canon_parent) = std::fs::canonicalize(parent) {
            for part in suffix.into_iter().rev() {
                canon_parent.push(part);
            }
            return Some(canon_parent);
        }
        cur = parent;
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn is_safe_temp_target(path: &std::path::Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    if path.to_str().is_some_and(|s| s.contains('\0')) {
        return false;
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    if is_symlink_or_reparse(path) {
        return false;
    }

    let Ok(canon_temp) = std::env::temp_dir().canonicalize() else {
        return false;
    };
    let Some(canon_target) = canonicalize_nearest_existing(path) else {
        return false;
    };
    let Ok(rel) = canon_target.strip_prefix(&canon_temp) else {
        return false;
    };

    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    let Some(first) = parts.first() else {
        return false;
    };
    first.starts_with("lyrel-git-test-")
        || (first.starts_with("lyrel-") && parts.iter().skip(1).any(|p| p == "worktrees"))
}

#[cfg(not(target_arch = "wasm32"))]
fn resolved_git_executable() -> &'static std::path::Path {
    use std::sync::OnceLock;
    static GIT_EXE: OnceLock<std::path::PathBuf> = OnceLock::new();
    GIT_EXE
        .get_or_init(|| {
            #[cfg(windows)]
            if std::env::var_os("GIT_EXEC_PATH").is_none()
                && let Some(path_var) = std::env::var_os("PATH")
            {
                for dir in std::env::split_paths(&path_var) {
                    let candidate = dir.join("git.exe");
                    if !candidate.is_file() {
                        continue;
                    }
                    let lower = candidate.to_string_lossy().to_ascii_lowercase();
                    if lower.contains("\\ucrt64\\bin\\git.exe")
                        || lower.contains("\\mingw64\\bin\\git.exe")
                    {
                        return candidate;
                    }
                    if let Some(pos) = lower.find("\\shims\\git.exe") {
                        let scoop_root =
                            std::path::PathBuf::from(&candidate.to_string_lossy()[..pos]);
                        for rel in [
                            "apps\\git\\current\\ucrt64\\bin\\git.exe",
                            "apps\\git\\current\\mingw64\\bin\\git.exe",
                        ] {
                            let direct = scoop_root.join(rel);
                            if direct.is_file() {
                                return direct;
                            }
                        }
                    }
                    if let Some(parent) = dir.parent() {
                        for rel in ["ucrt64\\bin\\git.exe", "mingw64\\bin\\git.exe"] {
                            let direct = parent.join(rel);
                            if direct.is_file() {
                                return direct;
                            }
                        }
                    }
                    return candidate;
                }
            }
            std::path::PathBuf::from("git")
        })
        .as_path()
}

#[cfg(not(target_arch = "wasm32"))]
fn get_or_init_seed_repo() -> Result<&'static std::path::Path, String> {
    use std::sync::OnceLock;
    static SEED_REPO: OnceLock<Result<std::path::PathBuf, String>> = OnceLock::new();
    let res = SEED_REPO.get_or_init(|| {
        let seed_root = std::env::temp_dir().join(format!(
            "lyrel-git-seed-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&seed_root).map_err(|e| format!("create seed repo dir: {e}"))?;
        run_git(&seed_root, &["init", "-b", "main"])?;
        run_git(&seed_root, &["config", "user.name", "LyrelTest"])?;
        run_git(&seed_root, &["config", "user.email", "test@lyrel.local"])?;
        run_git(&seed_root, &["config", "commit.gpgsign", "false"])?;
        std::fs::write(seed_root.join("README.md"), "# Lyrel temp repo\n")
            .map_err(|e| format!("write seed README.md: {e}"))?;
        run_git(&seed_root, &["add", "README.md"])?;
        run_git(&seed_root, &["commit", "-m", "initial commit"])?;
        Ok(seed_root)
    });
    match res {
        Ok(path) => Ok(path.as_path()),
        Err(err) => Err(err.clone()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("create dir {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("read dir {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("read dir entry: {e}"))?;
        let ty = entry
            .file_type()
            .map_err(|e| format!("stat dir entry: {e}"))?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("copy {} -> {}: {e}", entry.path().display(), target.display()))?;
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn run_git(cwd: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new(resolved_git_executable())
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("failed to execute git {args:?}: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "git {args:?} failed (exit {:?}): {stderr}",
            output.status.code()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_dir_traversal_and_paths_outside_lyrel_temp_fixture() {
        let temp = std::env::temp_dir();
        let traversal = temp
            .join("lyrel-git-test-abc")
            .join("..")
            .join("..")
            .join("evil");
        assert!(!is_safe_temp_target(&traversal));

        let unrelated = temp.join("not-lyrel").join("file.txt");
        assert!(!is_safe_temp_target(&unrelated));

        let temp_sibling = std::path::PathBuf::from(format!(
            "{}_evil",
            temp.to_string_lossy().trim_end_matches(['/', '\\'])
        ))
        .join("lyrel-git-test-abc")
        .join("file.txt");
        assert!(!is_safe_temp_target(&temp_sibling));

        let valid = temp.join("lyrel-git-test-abc").join("valid.txt");
        assert!(is_safe_temp_target(&valid));

        let valid_worktree = temp
            .join("lyrel-e2e-home")
            .join("worktrees")
            .join("prj_1")
            .join("wt_1")
            .join("dirty.txt");
        assert!(is_safe_temp_target(&valid_worktree));
    }
}
