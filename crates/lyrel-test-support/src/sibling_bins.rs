//! Cross-process locked, profile-aware sibling-binary bootstrap for
//! single-crate integration tests.
//!
//! `cargo test -p lyrel-cli` (likewise `-p lyrel-host` or `-p lyrel-runtime`)
//! on a clean target directory used to panic because the `lyrel-runtime` /
//! `lyrel-holder` binaries next to the test executable did not exist yet.
//! [`ensure_sibling_bins`] builds any missing sibling binaries on demand:
//! it honors the `CARGO` environment variable, builds with `--locked` from
//! the workspace root, targets the active profile directory (`debug`,
//! `release`, or a custom profile, including host-triple layouts), and
//! serializes concurrent test processes with an `fs2` exclusive lock so the
//! first parallel run cannot race the initial build (#653).

use std::path::{Path, PathBuf};
use std::process::Command;

/// Directory of the Cargo profile the currently running test executable was
/// built for (e.g. `<target>/debug`), walking up from `current_exe()` to the
/// first directory that looks like a Cargo profile output.
fn cargo_profile_dir() -> PathBuf {
    let exe = std::env::current_exe().expect("test executable path");
    exe.ancestors()
        .skip(1)
        .find(|directory| {
            directory.join(".cargo-lock").is_file()
                || directory.join("deps").is_dir()
                || directory.join("build").is_dir()
                || directory.join("incremental").is_dir()
        })
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            panic!(
                "cannot locate the Cargo profile directory for {}; build the sibling \
                 binaries manually or run the tests through cargo",
                exe.display()
            )
        })
}

/// The profile directory Cargo itself reported for this package's binaries.
/// `CARGO_BIN_EXE_<name>` is set both by `cargo test` and by cargo-nextest for
/// the binaries of the package under test, and it always names the directory
/// the build reported — which is also the directory the Windows Cargo wrapper
/// stages the pinned ConPTY into. Cargo variants that run test executables
/// from a private store (with the reported binaries elsewhere) make the
/// `current_exe()` probe point at a directory that never receives the staging,
/// so the reported path wins whenever it exists.
fn reported_profile_dir() -> Option<PathBuf> {
    for name in [
        "lyrel",
        "lyrel-runtime",
        "lyrel-holder",
        "lyrel-client",
        "lyrel-graphics-fixture",
    ] {
        if let Some(path) = std::env::var_os(format!("CARGO_BIN_EXE_{name}")) {
            let path = PathBuf::from(path);
            if path.is_file() {
                return path
                    .parent()
                    .map(Path::to_path_buf)
                    .filter(|dir| dir.is_dir());
            }
        }
    }
    None
}

fn profile_dir() -> PathBuf {
    reported_profile_dir().unwrap_or_else(cargo_profile_dir)
}

fn workspace_root() -> PathBuf {
    let compiled = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = compiled
        .parent()
        .and_then(|parent| parent.parent())
        .map(Path::to_path_buf);
    if let Some(workspace) =
        workspace.filter(|root| root.join("crates/lyrel-test-support/Cargo.toml").is_file())
    {
        return workspace;
    }
    let current = std::env::current_dir().expect("test process working directory");
    if current
        .join("crates/lyrel-test-support/Cargo.toml")
        .is_file()
    {
        return current;
    }
    panic!(
        "the lyrel workspace is not reachable from {} or {}; run the tests from a \
         lyrel source checkout",
        compiled.display(),
        current.display()
    );
}

fn host_triple() -> Option<&'static str> {
    static HOST: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
        let output = cargo_command().arg("-vV").output().ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout)
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
    });
    HOST.as_deref()
}

/// A `Command` for the cargo driving this test session: honors the `CARGO`
/// environment variable (set by cargo itself for build scripts and tests).
fn cargo_command() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn bin_package(bin_name: &str) -> &str {
    // The CLI binary is named `lyrel` but ships in the `lyrel-cli` package;
    // every other workspace binary shares its package's name.
    match bin_name {
        "lyrel" => "lyrel-cli",
        package => package,
    }
}

/// Ensure every named sibling binary exists in the current profile directory,
/// building the missing ones from the workspace root under an exclusive
/// cross-process lock. Returns the profile binary directory.
///
/// The build honors `--locked`, the `CARGO` environment variable, the
/// workspace root as working directory, and the active profile (including
/// custom profiles and host-triple layouts). Cargo implementations place
/// freshly built binaries in the profile directory itself; any executable
/// reported elsewhere (cargo forks with their own output layout, for
/// example) is copied next to the test executable so consumers can keep
/// spawning `dir/<name>`.
pub fn ensure_sibling_bins(bins: &[&str]) -> PathBuf {
    let profile_dir = profile_dir();
    let exe_name = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let bin_path = |name: &str| profile_dir.join(exe_name(name));
    let all_present = || bins.iter().all(|name| bin_path(name).is_file());
    if all_present() {
        return profile_dir;
    }

    std::fs::create_dir_all(&profile_dir)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", profile_dir.display()));
    let lock_path = profile_dir.join(".lyrel-sibling-bins-build.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap_or_else(|error| panic!("cannot open {}: {error}", lock_path.display()));
    {
        use fs2::FileExt as _;
        lock.lock_exclusive()
            .unwrap_or_else(|error| panic!("cannot lock {}: {error}", lock_path.display()));
    }
    // Another test process may have built the binaries while we waited.
    if all_present() {
        return profile_dir;
    }

    let profile = profile_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("debug")
        .to_owned();
    let triple = profile_dir.parent().and_then(|dir| {
        let name = dir.file_name()?.to_str()?;
        (Some(name) == host_triple()).then(|| name.to_owned())
    });

    let mut command = cargo_command();
    command
        .current_dir(workspace_root())
        .arg("build")
        .arg("--locked")
        .arg("--bins")
        .arg("--message-format=json-render-diagnostics");
    for name in bins {
        command.arg("-p").arg(bin_package(name));
    }
    if profile == "release" {
        command.arg("--release");
    } else if profile != "debug" {
        command.args(["--profile", &profile]);
    }
    let target_root = match &triple {
        Some(_) => profile_dir
            .parent()
            .and_then(|dir| dir.parent())
            .unwrap_or(&profile_dir)
            .to_path_buf(),
        None => profile_dir.parent().unwrap_or(&profile_dir).to_path_buf(),
    };
    command.arg("--target-dir").arg(&target_root);
    if let Some(triple) = &triple {
        command.args(["--target", triple.as_str()]);
    }

    let output = command
        .output()
        .unwrap_or_else(|error| panic!("cannot run the workspace build: {error}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "building sibling test binaries {bins:?} failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );

    // Standard cargo already placed the executables in `profile_dir`. Cargo
    // variants with their own output layout report the real path in the
    // JSON artifact stream; anything else is probed below the workspace
    // `target/` directory. Whatever differs is copied into `profile_dir`.
    for name in bins {
        if bin_path(name).is_file() {
            continue;
        }
        let reported = stdout.lines().filter_map(|line| {
            let message = serde_json::from_str::<serde_json::Value>(line).ok()?;
            if message["reason"] != "compiler-artifact" {
                return None;
            }
            (message["target"]["name"] == *name)
                .then(|| message["executable"].as_str().map(std::path::PathBuf::from))?
        });
        let mut candidates: Vec<PathBuf> = reported.collect();
        let mut push_candidate = |path: PathBuf| {
            if path.is_file() && !candidates.contains(&path) {
                candidates.push(path);
            }
        };
        for root in [
            target_root.join(&profile),
            workspace_root().join("target").join(&profile),
        ] {
            push_candidate(root.join(exe_name(name)));
            if let Some(triple) = &triple {
                push_candidate(root.join(triple).join(&profile).join(exe_name(name)));
            }
        }
        let source = candidates.first().unwrap_or_else(|| {
            panic!(
                "cargo built {name} but reported no executable\nstdout:\n{stdout}\nstderr:\n{stderr}"
            )
        });
        std::fs::copy(source, bin_path(name)).unwrap_or_else(|error| {
            panic!(
                "cannot copy {} to {}: {error}",
                source.display(),
                bin_path(name).display()
            )
        });
    }
    for name in bins {
        assert!(
            bin_path(name).is_file(),
            "cargo built {name} but {} is missing\nstdout:\n{stdout}\nstderr:\n{stderr}",
            bin_path(name).display()
        );
    }
    profile_dir
}
