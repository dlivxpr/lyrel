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

fn init_git_repo_with_origin(dir: &std::path::Path, remote_url: &str) {
    use lyrel_daemon::git_cli::{GitRunOptions, run_git_checked};
    run_git_checked(
        ["init", "--initial-branch=main"],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["remote", "add", "origin", remote_url],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn project_key_normalizes_remotes_and_groups_distinct_local_projects_across_hosts() {
    use lyrel_daemon::projects::{group_by_project_key, normalize_git_remote_project_key};

    // Equivalent URLs normalize to the exact same key.
    for url in [
        "https://github.com/LyrelDev/Core.git",
        "https://github.com/lyreldev/core/",
        "https://user:token@github.com:443/LyrelDev/Core.git",
        "git@github.com:LyrelDev/Core.git",
        "ssh://git@github.com:22/LyrelDev/Core.git",
        "git+ssh://git@GITHUB.COM/lyreldev/core",
        "git://github.com/LyrelDev/Core.git",
    ] {
        assert_eq!(
            normalize_git_remote_project_key(url).as_deref(),
            Some("github.com/lyreldev/core"),
            "url={url}"
        );
    }

    // Non-default ports remain distinct.
    assert_eq!(
        normalize_git_remote_project_key("ssh://git@git.example.com:2222/Team/App.git").as_deref(),
        Some("git.example.com:2222/team/app")
    );
    // Nested GitLab groups work cleanly.
    assert_eq!(
        normalize_git_remote_project_key("git@gitlab.com:org/sub/service.git").as_deref(),
        Some("gitlab.com/org/sub/service")
    );
    // Local file paths and traversal do not produce cross-host equivalence keys.
    assert_eq!(normalize_git_remote_project_key("file:///tmp/repo"), None);
    assert_eq!(normalize_git_remote_project_key("/var/repos/local"), None);
    assert_eq!(
        normalize_git_remote_project_key("https://github.com/org/../secret"),
        None
    );

    // Two distinct local repos with equivalent remotes keep distinct local IDs but share projectKey.
    let home = TempDir::new().unwrap();
    let repo_a = TempDir::new().unwrap();
    let repo_b = TempDir::new().unwrap();
    let repo_c = TempDir::new().unwrap();
    init_git_repo_with_origin(repo_a.path(), "git@github.com:LyrelDev/Core.git");
    init_git_repo_with_origin(repo_b.path(), "https://github.com/lyreldev/core");
    init_git_repo_with_origin(repo_c.path(), "https://codeberg.org/other/repo.git");

    let reg = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    let a = reg.add_or_open(repo_a.path()).unwrap();
    let b = reg.add_or_open(repo_b.path()).unwrap();
    let c = reg.add_or_open(repo_c.path()).unwrap();

    assert_ne!(a.project_id, b.project_id);
    assert!(is_valid_project_id(&a.project_id));
    assert!(is_valid_project_id(&b.project_id));
    assert_eq!(a.project_key.as_deref(), Some("github.com/lyreldev/core"));
    assert_eq!(b.project_key.as_deref(), Some("github.com/lyreldev/core"));
    assert_eq!(c.project_key.as_deref(), Some("codeberg.org/other/repo"));

    // Persisted across reload.
    let reloaded = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    let all = reloaded.list();
    let grouped = group_by_project_key(&all);
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped["github.com/lyreldev/core"].len(), 2);
    assert_eq!(grouped["codeberg.org/other/repo"].len(), 1);
}

#[test]
fn project_custom_icon_stores_safely_and_rejects_traversal_and_unexpected_extensions() {
    use lyrel_daemon::projects::{ProjectError, project_icons_dir};

    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let reg = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    let prj = reg.add_or_open(repo.path()).unwrap();

    let png_bytes = b"\x89PNG\r\n\x1a\nfake-icon";
    let updated = reg
        .set_custom_icon(&prj.project_id, "PNG", png_bytes)
        .unwrap();
    let expected_name = format!("{}.png", prj.project_id);
    assert_eq!(updated.custom_icon.as_deref(), Some(expected_name.as_str()));

    let icon_path = project_icons_dir(home.path()).join(&expected_name);
    assert!(icon_path.is_file());
    assert_eq!(fs::read(&icon_path).unwrap(), png_bytes);

    let read_back = reg.read_custom_icon(&prj.project_id).unwrap().unwrap();
    assert_eq!(read_back.file_name, expected_name);
    assert_eq!(read_back.extension, "png");
    assert_eq!(read_back.mime_type, "image/png");
    assert_eq!(read_back.bytes, png_bytes);

    // Replacing with a different allowed extension removes the previous icon file.
    let webp_bytes = b"RIFFfakeWEBP";
    let replaced = reg
        .set_custom_icon(&prj.project_id, "webp", webp_bytes)
        .unwrap();
    assert_eq!(
        replaced.custom_icon.as_deref(),
        Some(format!("{}.webp", prj.project_id).as_str())
    );
    assert!(!icon_path.exists());

    // Reject traversal IDs and disallowed extensions.
    for bad_id in ["../evil", "prj_0000000000000000/../x", "not-a-project-id"] {
        assert!(matches!(
            reg.set_custom_icon(bad_id, "png", png_bytes),
            Err(ProjectError::InvalidIcon(_))
        ));
    }
    for bad_ext in ["exe", "sh", "html", "js", "../png", "png/evil", ".png", ""] {
        assert!(
            matches!(
                reg.set_custom_icon(&prj.project_id, bad_ext, png_bytes),
                Err(ProjectError::InvalidIcon(_))
            ),
            "expected rejection for extension '{bad_ext}'"
        );
    }
    // Reject empty bytes.
    assert!(matches!(
        reg.set_custom_icon(&prj.project_id, "png", b""),
        Err(ProjectError::InvalidIcon(_))
    ));

    // Persisted icon survives reload and is removed when project is cleared/removed.
    let reloaded = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    assert_eq!(
        reloaded
            .read_custom_icon(&prj.project_id)
            .unwrap()
            .unwrap()
            .bytes,
        webp_bytes
    );

    let cleared = reloaded.clear_custom_icon(&prj.project_id).unwrap();
    assert!(cleared.custom_icon.is_none());
    assert!(
        reloaded
            .read_custom_icon(&prj.project_id)
            .unwrap()
            .is_none()
    );

    // Re-set then remove project cleans up icon file on disk.
    reloaded
        .set_custom_icon(&prj.project_id, "png", png_bytes)
        .unwrap();
    assert!(icon_path.is_file());
    assert!(reloaded.remove(&prj.project_id).unwrap());
    assert!(!icon_path.exists());
}

#[test]
fn project_custom_svg_icon_rejects_malicious_payloads_and_allows_safe_svg() {
    use lyrel_daemon::projects::{ProjectError, project_icons_dir};

    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let reg = ProjectRegistry::open(home.path().to_path_buf()).unwrap();
    let prj = reg.add_or_open(repo.path()).unwrap();
    let svg_path = project_icons_dir(home.path()).join(format!("{}.svg", prj.project_id));

    let malicious_svgs = [
        (
            "script",
            r#"<svg viewBox="0 0 24 24"><script>alert(1)</script></svg>"#,
        ),
        (
            "script-ns",
            r#"<svg><svg:script>alert(1)</svg:script></svg>"#,
        ),
        (
            "onload",
            r#"<svg onload="alert(1)"><circle cx="12" cy="12" r="8"/></svg>"#,
        ),
        (
            "onclick",
            r#"<svg><rect onclick='alert(1)' width="10" height="10"/></svg>"#,
        ),
        (
            "js-href",
            r#"<svg><a href="javascript:alert(1)"><rect/></a></svg>"#,
        ),
        (
            "js-entity-href",
            r#"<svg><a href="&#106;avascript:alert(1)"><rect/></a></svg>"#,
        ),
        (
            "ext-href",
            r#"<svg><image href="https://evil.example/x.png"/></svg>"#,
        ),
        (
            "ext-xlink-href",
            r#"<svg><use xlink:href="https://evil.example/sprite.svg#a"/></svg>"#,
        ),
        (
            "ext-url",
            r#"<svg><rect fill="url(https://evil.example/grad)"/></svg>"#,
        ),
        (
            "foreign-object",
            r#"<svg><foreignObject><div>hi</div></foreignObject></svg>"#,
        ),
        (
            "style-tag",
            r#"<svg><style>body{background:url(https://evil.example)}</style></svg>"#,
        ),
        (
            "doctype",
            r#"<!DOCTYPE svg [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><svg>&xxe;</svg>"#,
        ),
        ("entity", r#"<!ENTITY x "y"><svg></svg>"#),
        ("non-svg-root", r#"<html><body>not svg</body></html>"#),
        (
            "malformed-unclosed",
            r#"<svg><circle cx="12" cy="12" r="8">"#,
        ),
        ("malformed-mismatch", r#"<svg><g></rect></svg>"#),
    ];

    for (label, payload) in malicious_svgs {
        let err = reg.set_custom_icon(&prj.project_id, "svg", payload.as_bytes());
        assert!(
            matches!(err, Err(ProjectError::InvalidIcon(_))),
            "expected malicious SVG '{label}' to be rejected, got {err:?}"
        );
        assert!(
            !svg_path.exists(),
            "malicious SVG '{label}' must not be written to disk"
        );
    }

    // Valid SVG using local fragment references (`#grad`, `#shape`) succeeds.
    let valid_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs><linearGradient id="grad"><stop offset="0%"/></linearGradient><path id="shape" d="M0 0h24v24z"/></defs><use href="#shape" fill="url(#grad)"/></svg>"##;
    let updated = reg
        .set_custom_icon(&prj.project_id, "svg", valid_svg)
        .unwrap();
    assert_eq!(
        updated.custom_icon.as_deref(),
        Some(format!("{}.svg", prj.project_id).as_str())
    );
    assert!(svg_path.is_file());
    assert_eq!(
        reg.read_custom_icon(&prj.project_id)
            .unwrap()
            .unwrap()
            .bytes,
        valid_svg
    );
}
