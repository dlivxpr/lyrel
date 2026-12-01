#![cfg(any(target_os = "macos", target_os = "windows"))]

use std::io::Write as _;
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

#[test]
#[ignore = "rebuilds the fixture in an explicitly designated disposable checkout"]
fn consumer_rejects_stale_fixtures_after_only_the_workspace_manifest_changes() {
    let root = workspace_root().canonicalize().unwrap();
    let sandbox_checkout = PathBuf::from(
        std::env::var_os("LYREL_TEST_GRAPHICS_FIXTURE_MANIFEST_SANDBOX")
            .expect("set LYREL_TEST_GRAPHICS_FIXTURE_MANIFEST_SANDBOX to this disposable checkout"),
    );
    assert_eq!(sandbox_checkout.canonicalize().unwrap(), root);

    let fixture = Path::new(env!("CARGO_BIN_EXE_lyrel-graphics-fixture"));
    assert_resolved_fixture(fixture, None);
    let sandbox = tempfile::tempdir().unwrap();
    let stale = sandbox.path().join(fixture.file_name().unwrap());
    std::fs::copy(fixture, &stale).unwrap();
    let old = fixture_source_identity(&root).unwrap();

    let manifest = root.join("Cargo.toml");
    let original = std::fs::read(&manifest).unwrap();
    let result = std::panic::catch_unwind(|| {
        std::fs::OpenOptions::new()
            .append(true)
            .open(&manifest)
            .unwrap()
            .write_all(b"\n# lyrel graphics fixture manifest acceptance\n")
            .unwrap();

        // Auto-discovery must replace the stale production binary. A stale
        // configured binary must yield to the rebuilt default, and subsequent
        // auto-discovery must resolve that same verified path.
        assert_resolved_fixture(fixture, None);
        assert_ne!(fixture_source_identity(&root).unwrap(), old);
        let rebuilt = std::fs::metadata(fixture).unwrap().modified().unwrap();
        assert_resolved_fixture(fixture, Some(&stale));
        assert_resolved_fixture(fixture, None);
        assert_eq!(
            std::fs::metadata(fixture).unwrap().modified().unwrap(),
            rebuilt
        );
    });
    std::fs::write(&manifest, original).expect("put the disposable manifest back");
    std::fs::copy(&stale, fixture).expect("put the original fixture back for other consumers");
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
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
    let root = workspace_root();
    let path = graphics_fixture::bin();
    let output = Command::new(path).arg("identity").output().unwrap();
    let identity = successful_stdout(&output).trim();
    assert_eq!(identity, fixture_source_identity(root).unwrap());
    println!("fixture: {}", path.display());
}

fn workspace_root() -> &'static Path {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().unwrap().parent().unwrap()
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
