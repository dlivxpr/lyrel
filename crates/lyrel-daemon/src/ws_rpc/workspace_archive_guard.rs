//! Reference-counted workspace archive guards and handle cleanup preventing new subscriptions
//! or terminals from attaching while a workspace directory is being archived.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::context::SharedDaemonState;

#[derive(Default)]
struct ArchivingGuardRegistry {
    workspace_counts: HashMap<String, usize>,
    cwd_counts: HashMap<String, usize>,
}

fn archiving_guard_registry() -> &'static Mutex<ArchivingGuardRegistry> {
    static REGISTRY: OnceLock<Mutex<ArchivingGuardRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(ArchivingGuardRegistry::default()))
}

fn normalize_archiving_cwd_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let stripped = if cfg!(windows) {
        if let Some(unc) = trimmed.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else if let Some(local) = trimmed.strip_prefix(r"\\?\") {
            local.to_owned()
        } else {
            trimmed.to_owned()
        }
    } else {
        trimmed.to_owned()
    };
    let mut slashed = stripped.replace('\\', "/");
    while slashed.len() > 1 && slashed.ends_with('/') {
        if cfg!(windows) && slashed.len() == 3 && slashed.as_bytes()[1] == b':' {
            break;
        }
        slashed.pop();
    }
    if cfg!(windows) {
        slashed.to_ascii_lowercase()
    } else {
        slashed
    }
}

fn collect_archiving_cwd_keys(raw: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let lex = normalize_archiving_cwd_key(raw);
    if !lex.is_empty() {
        keys.push(lex);
    }
    let raw_path = std::path::Path::new(raw);
    if let Ok(canon) = std::fs::canonicalize(raw_path) {
        let ck = normalize_archiving_cwd_key(&canon.to_string_lossy());
        if !ck.is_empty() && !keys.contains(&ck) {
            keys.push(ck);
        }
    }
    keys
}

pub(crate) struct ArchivingScopeGuard {
    workspace_id: String,
    cwd_keys: Vec<String>,
}

impl ArchivingScopeGuard {
    pub(crate) fn enter(state: &SharedDaemonState, workspace_id: &str) -> Self {
        let cwd_keys = state
            .workspaces
            .get(workspace_id)
            .ok()
            .flatten()
            .map(|ws| collect_archiving_cwd_keys(&ws.cwd))
            .unwrap_or_default();
        let mut reg = archiving_guard_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *reg.workspace_counts
            .entry(workspace_id.to_owned())
            .or_insert(0) += 1;
        for key in &cwd_keys {
            *reg.cwd_counts.entry(key.clone()).or_insert(0) += 1;
        }
        Self {
            workspace_id: workspace_id.to_owned(),
            cwd_keys,
        }
    }
}

impl Drop for ArchivingScopeGuard {
    fn drop(&mut self) {
        let mut reg = archiving_guard_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(count) = reg.workspace_counts.get_mut(&self.workspace_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                reg.workspace_counts.remove(&self.workspace_id);
            }
        }
        for key in &self.cwd_keys {
            if let Some(count) = reg.cwd_counts.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    reg.cwd_counts.remove(key);
                }
            }
        }
    }
}

fn cwd_key_is_equal_or_under(candidate: &str, root: &str) -> bool {
    if candidate == root {
        return true;
    }
    if root == "/" {
        return candidate.starts_with('/');
    }
    if root.ends_with('/') {
        candidate.starts_with(root)
    } else {
        candidate.len() > root.len()
            && candidate.starts_with(root)
            && candidate.as_bytes().get(root.len()) == Some(&b'/')
    }
}

pub(crate) fn is_archiving_blocked(workspace_id: Option<&str>, cwd: Option<&str>) -> bool {
    let reg = archiving_guard_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ws_id) = workspace_id
        && reg.workspace_counts.contains_key(ws_id)
    {
        return true;
    }
    if let Some(raw_cwd) = cwd
        && !reg.cwd_counts.is_empty()
    {
        let keys = collect_archiving_cwd_keys(raw_cwd);
        for candidate in &keys {
            for arch_key in reg.cwd_counts.keys() {
                if cwd_key_is_equal_or_under(candidate, arch_key) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) async fn cleanup_workspace_handles_before_archive(
    state: &SharedDaemonState,
    workspace_id: &str,
) {
    let target_ws = state.workspaces.get(workspace_id).ok().flatten();
    let ws_cwd_buf = target_ws
        .as_ref()
        .map(|ws| std::path::PathBuf::from(&ws.cwd));

    // 1. Unregister from `git_runtime_store` FIRST so no debounced `git_root_watcher` or
    //    `checkout_worktree_watcher` event re-attaches `ws_cwd` during teardown.
    state
        .git_runtime_store
        .unregister_workspace_by_id(workspace_id);

    // 2. Stop any running scripts/services bound to this workspace (including those removed from config).
    state
        .workspace_scripts
        .stop_all_for_workspace(workspace_id)
        .await;

    // 3. Kill all terminals owned by this workspace or running in/under `ws_cwd` and wait for
    //    the worker to confirm child/ConPTY release.
    let _ = state
        .terminals
        .kill_terminals_for_workspace(workspace_id, ws_cwd_buf.as_deref())
        .await;

    // 4. Detach all directory/diff/fs/checkout watchers and invoke `file_observer.unsubscribe_cwd`
    //    as a final catch-all barrier so zero `ReadDirectoryChangesW` handles remain.
    let _ = state
        .checkout_worktree_watcher
        .unwatch_workspace(workspace_id)
        .await;
    if let Some(ref ws_cwd) = ws_cwd_buf {
        let _ = state.checkout_worktree_watcher.unwatch_cwd(ws_cwd).await;
        state.directory_watch.detach_cwd(ws_cwd).await;
        state.diff_service.unsubscribe_cwd(ws_cwd).await;
        state.fs_subscriptions.unsubscribe_cwd(ws_cwd).await;
        let _ = state.file_observer.unsubscribe_cwd(ws_cwd).await;
    }

    // 5. `notify::RecommendedWatcher::drop()` and ConPTY `ClosePseudoConsole` on Windows release
    //    kernel directory handles asynchronously; yield briefly and sweep once more in case any
    //    in-flight subscribe/create task raced into registration just before the archiving guard.
    tokio::time::sleep(Duration::from_millis(150)).await;
    if let Some(ref ws_cwd) = ws_cwd_buf {
        let _ = state
            .terminals
            .kill_terminals_for_workspace(workspace_id, Some(ws_cwd))
            .await;
        state.directory_watch.detach_cwd(ws_cwd).await;
        state.diff_service.unsubscribe_cwd(ws_cwd).await;
        state.fs_subscriptions.unsubscribe_cwd(ws_cwd).await;
        let _ = state.file_observer.unsubscribe_cwd(ws_cwd).await;
    }
}
