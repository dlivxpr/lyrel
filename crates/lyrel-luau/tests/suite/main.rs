mod host_half_isolation;
mod plugin_manifest_and_check;
mod window_half_isolation;

use std::path::{Path, PathBuf};
use std::sync::Once;

fn fixture_name() -> String {
    format!("host_exec_fixture{}", std::env::consts::EXE_SUFFIX)
}

/// Locates the `host_exec_fixture` example binary, building it once per
/// process if absent (`cargo test --test suite` does not build examples on its
/// own). Tests may run from a target directory unrelated to the workspace
/// `./target` (shared target dirs, custom runners), so every plausible
/// location is probed.
pub(crate) fn host_exec_fixture_path() -> PathBuf {
    static READY: Once = Once::new();
    READY.call_once(|| {
        if find_fixture().is_some() {
            return;
        }
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .to_path_buf();
        let status = std::process::Command::new(cargo)
            .current_dir(workspace_root)
            .args([
                "build",
                "--locked",
                "-p",
                "lyrel-luau",
                "--example",
                "host_exec_fixture",
            ])
            .status()
            .expect("invoke cargo build for host_exec_fixture");
        assert!(status.success(), "building host_exec_fixture failed");
    });

    find_fixture().unwrap_or_else(|| {
        panic!(
            "host_exec_fixture example binary not found; build it with --example host_exec_fixture"
        )
    })
}

fn find_fixture() -> Option<PathBuf> {
    let name = fixture_name();
    // Walk up from the running test executable looking for examples/<name>.
    let mut dir = std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf);
    while let Some(d) = dir {
        let candidate = d.join("examples").join(&name);
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    // Fall back to the workspace ./target/debug layout.
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf();
    for profile in ["debug", "release"] {
        let candidate = workspace_root
            .join("target")
            .join(profile)
            .join("examples")
            .join(&name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
