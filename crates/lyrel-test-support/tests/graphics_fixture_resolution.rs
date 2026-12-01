#![cfg(any(target_os = "macos", target_os = "windows"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use lyrel_test_support::{fixture_identity::fixture_source_identity, graphics_fixture};

#[test]
fn consumer_resolves_current_fixture() {
    // The resolver memoizes its result for a test process. Probe each
    // discovery mode in its own process, with no global environment changes.
    if std::env::var_os("LYREL_TEST_GRAPHICS_FIXTURE_PROBE").is_some() {
        probe_fixture();
        return;
    }

    let fixture = Path::new(env!("CARGO_BIN_EXE_lyrel-graphics-fixture"));
    let sandbox = tempfile::tempdir().unwrap();
    let configured = sandbox.path().join(fixture.file_name().unwrap());
    std::fs::copy(fixture, &configured).unwrap();

    assert_resolved_fixture(&configured, Some(&configured));
    assert_resolved_fixture(fixture, None);
}

fn assert_resolved_fixture(expected: &Path, configured: Option<&Path>) {
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "consumer_resolves_current_fixture",
            "--nocapture",
        ])
        .env("LYREL_TEST_GRAPHICS_FIXTURE_PROBE", "1");
    if let Some(configured) = configured {
        child.env("LYREL_GRAPHICS_FIXTURE_BIN", configured);
    } else {
        child.env_remove("LYREL_GRAPHICS_FIXTURE_BIN");
    }
    let output = child.output().unwrap();
    let stdout = successful_stdout(&output);
    let resolved = stdout
        .lines()
        .find_map(|line| line.strip_prefix("fixture: "))
        .map(PathBuf::from)
        .expect("consumer did not report the fixture it resolved");
    assert_eq!(
        resolved.canonicalize().unwrap(),
        expected.canonicalize().unwrap()
    );
}

fn probe_fixture() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().unwrap().parent().unwrap();
    let path = graphics_fixture::bin();
    let output = Command::new(path).arg("identity").output().unwrap();
    let identity = successful_stdout(&output).trim();
    assert_eq!(identity, fixture_source_identity(root).unwrap());
    println!("fixture: {}", path.display());
}

fn successful_stdout(output: &Output) -> &str {
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{}\nstdout:\n{stdout}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}
