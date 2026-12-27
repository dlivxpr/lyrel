//! Behavioral tests for minimal Project registry (`prj_<16 hex>`), pure-directory Workspace
//! lifecycle (`ExternalDirectoryBacking`), and **Last prompt** timestamp invariants.

use std::fs;
use std::sync::Arc;

use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::projects::{ProjectRegistry, is_valid_project_id};
use lyrel_daemon::workspaces::{PromptOrigin, WorkspaceKind, WorkspaceRegistry};
use tempfile::TempDir;

#[test]
fn project_registry_assigns_stable_prj_hex16_id_and_persists_crud() {
    let home = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();

    let reg = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    let added = reg.add_or_open(repo_dir.path()).unwrap();
    assert!(
        is_valid_project_id(&added.project_id),
        "expected prj_<16 hex>, got {}",
        added.project_id
    );

    // Re-adding the same path returns the exact same project ID.
    let readded = reg.add_or_open(repo_dir.path()).unwrap();
    assert_eq!(readded.project_id, added.project_id);

    // Rename persists across reload.
    let renamed = reg
        .rename(&added.project_id, Some("Lyrel Core".to_owned()))
        .unwrap();
    assert_eq!(renamed.custom_name.as_deref(), Some("Lyrel Core"));

    let reloaded = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    let list = reloaded.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].project_id, added.project_id);
    assert_eq!(list[0].custom_name.as_deref(), Some("Lyrel Core"));

    // Remove succeeds without deleting the directory on disk.
    assert!(reloaded.remove(&added.project_id).unwrap());
    assert!(reloaded.list().is_empty());
    assert!(repo_dir.path().is_dir());

    // Re-adding the same directory yields the same deterministic prj_<16 hex> ID.
    let readded_after_remove = reloaded.add_or_open(repo_dir.path()).unwrap();
    assert_eq!(readded_after_remove.project_id, added.project_id);
}

#[test]
fn pure_directory_workspace_persists_in_sqlite_and_archive_never_deletes_disk_dir() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let marker = project_dir.path().join("README.md");
    fs::write(&marker, "keep me").unwrap();

    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let projects = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    let project = projects.add_or_open(project_dir.path()).unwrap();

    let workspaces = WorkspaceRegistry::new(Arc::clone(&db));
    let ws = workspaces
        .create_directory_workspace(
            Some(project.project_id.clone()),
            project_dir.path(),
            Some("Main dir".to_owned()),
            false,
            false,
        )
        .unwrap();

    assert_eq!(ws.kind, WorkspaceKind::Directory);
    assert_eq!(ws.project_id.as_deref(), Some(project.project_id.as_str()));
    assert_eq!(ws.title.as_deref(), Some("Main dir"));
    assert!(ws.archived_at.is_none());

    // Switch / get returns persisted workspace.
    let fetched = workspaces.get(&ws.workspace_id).unwrap().unwrap();
    assert_eq!(fetched.workspace_id, ws.workspace_id);
    assert_eq!(fetched.kind, WorkspaceKind::Directory);

    // Archive MUST NOT delete the physical directory or its files.
    let archived = workspaces.archive(&ws.workspace_id).unwrap();
    assert!(archived.archived_at.is_some());
    assert!(project_dir.path().is_dir());
    assert_eq!(fs::read_to_string(&marker).unwrap(), "keep me");

    // Default active list excludes archived; archive list includes it.
    assert!(workspaces.list(false, false).unwrap().is_empty());
    let archived_list = workspaces.list_archived(100, false).unwrap();
    assert_eq!(archived_list.len(), 1);
    assert_eq!(archived_list[0].workspace_id, ws.workspace_id);

    // Unarchive restores it.
    let restored = workspaces.unarchive(&ws.workspace_id).unwrap();
    assert!(restored.archived_at.is_none());
    assert_eq!(workspaces.list(false, false).unwrap().len(), 1);
}

#[test]
fn last_prompt_advances_only_on_human_submissions_including_archived_workspaces() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let workspaces = WorkspaceRegistry::new(Arc::clone(&db));

    let ws = workspaces
        .create_directory_workspace(
            None,
            project_dir.path(),
            Some("Prompt test".to_owned()),
            false,
            false,
        )
        .unwrap();
    assert!(ws.last_user_message_at.is_none());

    let t1 = "2026-12-26T10:00:00.000Z";
    let t2 = "2026-12-26T11:00:00.000Z";
    let t3 = "2026-12-26T12:00:00.000Z";
    let t4 = "2026-12-26T13:00:00.000Z";

    // Automation, inter-agent, and view events MUST NOT advance last prompt.
    assert!(
        !workspaces
            .record_prompt_activity(&ws.workspace_id, PromptOrigin::Automation, t1)
            .unwrap()
    );
    assert!(
        !workspaces
            .record_prompt_activity(&ws.workspace_id, PromptOrigin::InterAgent, t1)
            .unwrap()
    );
    assert!(
        !workspaces
            .record_prompt_activity(&ws.workspace_id, PromptOrigin::View, t1)
            .unwrap()
    );
    assert!(
        workspaces
            .get(&ws.workspace_id)
            .unwrap()
            .unwrap()
            .last_user_message_at
            .is_none()
    );

    // Human prompt advances it.
    assert!(
        workspaces
            .record_prompt_activity(&ws.workspace_id, PromptOrigin::Human, t2)
            .unwrap()
    );
    assert_eq!(
        workspaces
            .get(&ws.workspace_id)
            .unwrap()
            .unwrap()
            .last_user_message_at
            .as_deref(),
        Some(t2)
    );

    // Non-human events after a human prompt still do not advance it.
    assert!(
        !workspaces
            .record_prompt_activity(&ws.workspace_id, PromptOrigin::Automation, t3)
            .unwrap()
    );
    assert_eq!(
        workspaces
            .get(&ws.workspace_id)
            .unwrap()
            .unwrap()
            .last_user_message_at
            .as_deref(),
        Some(t2)
    );

    // Older human prompt does not move the timestamp backwards.
    assert!(
        !workspaces
            .record_prompt_activity(&ws.workspace_id, PromptOrigin::Human, t1)
            .unwrap()
    );
    assert_eq!(
        workspaces
            .get(&ws.workspace_id)
            .unwrap()
            .unwrap()
            .last_user_message_at
            .as_deref(),
        Some(t2)
    );

    // Archive workspace and submit a human prompt: MUST STILL advance last prompt!
    workspaces.archive(&ws.workspace_id).unwrap();
    assert!(
        workspaces
            .record_prompt_activity(&ws.workspace_id, PromptOrigin::Human, t4)
            .unwrap()
    );
    assert_eq!(
        workspaces
            .get(&ws.workspace_id)
            .unwrap()
            .unwrap()
            .last_user_message_at
            .as_deref(),
        Some(t4)
    );
}
