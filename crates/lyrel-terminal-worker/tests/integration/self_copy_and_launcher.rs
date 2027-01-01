use std::fs;
use std::path::PathBuf;

use lyrel_terminal_worker::self_copy::{
    SHELL_INTEGRATION_DIR_NAME, ensure_self_copy, reap_stale_self_copies, terminal_worker_root,
};

#[test]
fn self_copy_copies_binary_and_shell_integration_and_reaps_unreferenced() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let src_dir = tmp.path().join("install");
    fs::create_dir_all(src_dir.join(SHELL_INTEGRATION_DIR_NAME).join("zsh")).unwrap();

    let src_exe = src_dir.join("lyrel-terminal-worker.exe");
    fs::write(&src_exe, b"binary-v1-content").unwrap();
    fs::write(
        src_dir
            .join(SHELL_INTEGRATION_DIR_NAME)
            .join("zsh")
            .join(".zshrc"),
        b"# lyrel shell integration",
    )
    .unwrap();

    let copy1 = ensure_self_copy(&home, &src_exe, "0.1.0", None).expect("self copy v1");
    assert!(copy1.copied);
    assert!(copy1.copy_dir.starts_with(terminal_worker_root(&home)));
    assert!(copy1.version_hash.starts_with("0.1.0-"));
    assert_eq!(
        fs::read(&copy1.executable_path).unwrap(),
        b"binary-v1-content"
    );
    assert!(
        copy1
            .shell_integration_dir
            .as_ref()
            .unwrap()
            .join("zsh")
            .join(".zshrc")
            .exists()
    );

    // Prepare a second version copy to test stale reaper.
    let src_exe2 = src_dir.join("lyrel-terminal-worker-v2.exe");
    fs::write(&src_exe2, b"binary-v2-content").unwrap();
    let copy2 = ensure_self_copy(&home, &src_exe2, "0.2.0", None).expect("self copy v2");
    assert_ne!(copy1.copy_dir, copy2.copy_dir);

    // Reserved directories (`records`, `sock`) must never be removed by stale copy reaper.
    let records_dir = terminal_worker_root(&home).join("records");
    let sock_dir = terminal_worker_root(&home).join("sock");
    fs::create_dir_all(&records_dir).unwrap();
    fs::create_dir_all(&sock_dir).unwrap();

    let removed = reap_stale_self_copies(&home, &[PathBuf::from(&copy2.copy_dir)])
        .expect("reap stale copies");
    assert_eq!(removed.len(), 1);
    assert!(!copy1.copy_dir.exists());
    assert!(copy2.copy_dir.exists());
    assert!(records_dir.exists());
    assert!(sock_dir.exists());
}
