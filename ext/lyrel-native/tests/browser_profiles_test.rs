//! Public-seam tests for `(route, profile)` browser partition management.

use lyrel_native::browser_profiles::{
    BrowserProfileErrorCode, BrowserProfileStore, DEFAULT_PROFILE_ID, DEFAULT_PROFILE_LABEL,
    validate_profile_id,
};
use tempfile::TempDir;

#[test]
fn validates_profile_ids_against_traversal_reserved_and_control_chars() {
    for good in ["work", "staging-1", "acct_02", "A", "team-alpha_9"] {
        assert_eq!(validate_profile_id(good), Ok(()), "expected valid: {good}");
    }
    for bad in [
        "",
        "   ",
        ".",
        "..",
        "../escape",
        "a/b",
        "a\\b",
        "a:b",
        "default",
        "Default",
        "DEFAULT",
        "con",
        "CON",
        "prn",
        "aux",
        "nul",
        "com1",
        "COM9",
        "lpt1",
        "LPT9",
        "bad name",
        "bad\nname",
        "bad\0name",
        "-leading-dash",
    ] {
        assert!(
            validate_profile_id(bad).is_err(),
            "expected invalid profile id: {bad:?}"
        );
    }
    let too_long = "a".repeat(65);
    assert!(validate_profile_id(&too_long).is_err());
}

#[test]
fn manages_default_and_named_profiles_isolated_by_route() {
    let dir = TempDir::new().unwrap();
    let store = BrowserProfileStore::open(dir.path()).unwrap();

    // Default always exists on every route without explicit creation.
    let initial = store.list("host-a").unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].id, DEFAULT_PROFILE_ID);
    assert_eq!(initial[0].label, DEFAULT_PROFILE_LABEL);
    assert!(initial[0].is_default);

    // Create named profiles on two different routes with the same ID.
    let a_work = store
        .create("host-a", "work", Some("Work Account"))
        .unwrap();
    let a_pers = store.create("host-a", "personal", None).unwrap();
    let b_work = store.create("host-b", "work", Some("Remote Work")).unwrap();

    assert_ne!(a_work.data_dir, a_pers.data_dir);
    assert_ne!(a_work.data_dir, b_work.data_dir);
    assert!(a_work.data_dir.starts_with(dir.path()));
    assert!(a_work.data_dir.is_dir());

    // Duplicate IDs rejected case-insensitively on same route.
    let dup = store.create("host-a", "WORK", None).unwrap_err();
    assert_eq!(dup.code, BrowserProfileErrorCode::AlreadyExists);

    // Clearing data removes contents inside only the target partition, keeping definition & siblings.
    let a_default = store.partition_dir("host-a", DEFAULT_PROFILE_ID).unwrap();
    let cookie_default = a_default.join("Cookies");
    let cookie_work = a_work.data_dir.join("Cookies");
    let cookie_b_work = b_work.data_dir.join("Cookies");
    std::fs::write(&cookie_default, b"d").unwrap();
    std::fs::write(&cookie_work, b"w").unwrap();
    std::fs::write(&cookie_b_work, b"b").unwrap();

    // Clearing Default is allowed and leaves Default intact.
    store.clear_data("host-a", DEFAULT_PROFILE_ID).unwrap();
    assert!(!cookie_default.exists());
    assert!(a_default.is_dir());
    assert!(cookie_work.exists());
    assert!(cookie_b_work.exists());

    // Deleting Default is strictly refused.
    let del_def = store.delete("host-a", DEFAULT_PROFILE_ID).unwrap_err();
    assert_eq!(del_def.code, BrowserProfileErrorCode::DefaultProtected);

    // Deleting a named profile removes its dir & entry without touching siblings or other routes.
    store.delete("host-a", "work").unwrap();
    assert!(!a_work.data_dir.exists());
    assert!(cookie_b_work.exists());
    assert!(a_pers.data_dir.is_dir());

    // Persistence survives reopening store.
    let reopened = BrowserProfileStore::open(dir.path()).unwrap();
    let ids_a: Vec<_> = reopened
        .list("host-a")
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids_a, vec!["default", "personal"]);
    let ids_b: Vec<_> = reopened
        .list("host-b")
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids_b, vec!["default", "work"]);

    // Deleting unknown profile returns NotFound.
    let missing = reopened.delete("host-a", "missing").unwrap_err();
    assert_eq!(missing.code, BrowserProfileErrorCode::NotFound);
}

#[test]
fn route_keys_with_traversal_or_url_chars_stay_contained_inside_base_dir() {
    let dir = TempDir::new().unwrap();
    let store = BrowserProfileStore::open(dir.path()).unwrap();
    let tricky_a = "../../etc/passwd";
    let tricky_b = "wss://example.com:6789/ws?token=secret#frag";
    let pa = store.partition_dir(tricky_a, DEFAULT_PROFILE_ID).unwrap();
    let pb = store.partition_dir(tricky_b, DEFAULT_PROFILE_ID).unwrap();
    assert!(pa.starts_with(dir.path()));
    assert!(pb.starts_with(dir.path()));
    assert_ne!(pa, pb);
    assert!(!pa.to_string_lossy().contains("secret"));
}

#[test]
fn clear_data_and_delete_reject_invalid_traversal_ids_and_handle_nested_dirs() {
    let dir = TempDir::new().unwrap();
    let store = BrowserProfileStore::open(dir.path()).unwrap();
    let profile = store.create("host-a", "nested", None).unwrap();
    let sub = profile.data_dir.join("Cache").join("Sub");
    std::fs::create_dir_all(&sub).unwrap();
    let file = sub.join("entry.bin");
    std::fs::write(&file, b"cached").unwrap();

    for bad in ["../escape", "a/b", "a\\b", ".."] {
        assert_eq!(
            store.clear_data("host-a", bad).unwrap_err().code,
            BrowserProfileErrorCode::InvalidProfileId
        );
        assert_eq!(
            store.delete("host-a", bad).unwrap_err().code,
            BrowserProfileErrorCode::NotFound
        );
    }

    store.clear_data("host-a", "nested").unwrap();
    assert!(profile.data_dir.is_dir());
    assert!(!file.exists());
    assert!(!sub.exists());

    store.delete("host-a", "nested").unwrap();
    assert!(!profile.data_dir.exists());
}

#[test]
fn refuses_symlinked_profile_roots_and_does_not_follow_symlink_entries_on_clear() {
    let base_dir = TempDir::new().unwrap();
    let outside_dir = TempDir::new().unwrap();
    let sentinel = outside_dir.path().join("sentinel.txt");
    std::fs::write(&sentinel, b"do-not-delete").unwrap();

    let store = BrowserProfileStore::open(base_dir.path()).unwrap();
    let work = store.create("host-a", "work", None).unwrap();

    // 1. Symlink entry inside a non-symlink profile directory: clear_data removes the link
    //    without touching the target outside base_dir.
    let link_inside = work.data_dir.join("linked_outside");
    let link_res = {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside_dir.path(), &link_inside)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(outside_dir.path(), &link_inside)
        }
    };
    if let Err(err) = link_res {
        #[cfg(windows)]
        if err.raw_os_error() == Some(1314) || err.kind() == std::io::ErrorKind::PermissionDenied {
            eprintln!("skipping symlink test on Windows without symlink privilege: {err}");
            return;
        }
        panic!("failed to create directory symlink for test: {err}");
    }

    store.clear_data("host-a", "work").unwrap();
    assert!(!link_inside.exists());
    assert!(sentinel.exists(), "outside target must remain intact");

    // 2. Symlinked profile root: both clear_data and delete must fail with SymlinkForbidden
    //    and leave both the outside target and manifest entry intact.
    let sym = store.create("host-a", "symroot", None).unwrap();
    std::fs::remove_dir_all(&sym.data_dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside_dir.path(), &sym.data_dir).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(outside_dir.path(), &sym.data_dir).unwrap();

    let clear_err = store.clear_data("host-a", "symroot").unwrap_err();
    assert_eq!(clear_err.code, BrowserProfileErrorCode::SymlinkForbidden);
    assert_eq!(clear_err.code.as_str(), "ERR_SYMLINK_FORBIDDEN");
    assert!(sentinel.exists());

    let delete_err = store.delete("host-a", "symroot").unwrap_err();
    assert_eq!(delete_err.code, BrowserProfileErrorCode::SymlinkForbidden);
    assert!(sentinel.exists());
    let manifest_raw = std::fs::read_to_string(base_dir.path().join("profiles.json")).unwrap();
    assert!(
        manifest_raw.contains("\"symroot\""),
        "manifest entry must remain intact when delete refuses a symlinked root"
    );
}
