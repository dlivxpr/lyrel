//! Next `lyrel-runtime + lyrel-holder` test harness and lightweight PTY
//! fixture binary (`lyrel-graphics-fixture`) discovery/build plumbing.
//!
//! GUI-free on purpose: everything here drives real `lyrel-runtime`,
//! `lyrel-holder`, and `lyrel-client` processes over `PUSH_ENDPOINT`
//! (`terminal-runtime-v2.json`), with zero legacy daemon dependencies.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::PushClient;
use lyrel_transport::PUSH_ENDPOINT;
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size, Terminal};

const GRAPHICS_FIXTURE_BIN: &str = "lyrel-graphics-fixture";
const GRAPHICS_FIXTURE_BIN_ENV: &str = "LYREL_GRAPHICS_FIXTURE_BIN";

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
        "the graphics fixture sources are not reachable from {} or {}; run the tests from a \
         lyrel source checkout",
        compiled.display(),
        current.display()
    );
}

static GRAPHICS_FIXTURE_EXPECTED_IDENTITY: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| {
        let root = workspace_root();
        crate::fixture_identity::fixture_source_identity(&root).unwrap_or_else(|error| {
            panic!(
                "cannot identify the graphics fixture sources under {}: {error}",
                root.display()
            )
        })
    });

fn graphics_fixture_reported_identity(path: &Path) -> Option<String> {
    let output = Command::new(path)
        .arg("identity")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim().to_owned())
}

fn graphics_fixture_verify(path: &Path) {
    let expected = GRAPHICS_FIXTURE_EXPECTED_IDENTITY.as_str();
    match graphics_fixture_reported_identity(path) {
        Some(reported) if reported == expected => {}
        Some(reported) => panic!(
            "graphics fixture binary {} was built from other sources (expected identity {expected}, \
             reported {reported}); rebuild it with `cargo build --locked -p lyrel-test-support \
             --bin lyrel-graphics-fixture`",
            path.display()
        ),
        None => panic!(
            "graphics fixture binary {} did not report its build identity; rebuild it with \
             `cargo build --locked -p lyrel-test-support --bin lyrel-graphics-fixture`",
            path.display()
        ),
    }
}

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
                "cannot locate the Cargo profile for {}; set {GRAPHICS_FIXTURE_BIN_ENV} \
                 to a matching prebuilt {GRAPHICS_FIXTURE_BIN}",
                exe.display()
            )
        })
}

fn graphics_fixture_default_path() -> PathBuf {
    cargo_profile_dir().join(format!(
        "{GRAPHICS_FIXTURE_BIN}{}",
        std::env::consts::EXE_SUFFIX
    ))
}

fn graphics_fixture_host_triple() -> Option<&'static str> {
    static HOST: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
        let output = Command::new("rustc").arg("-vV").output().ok()?;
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

fn build_workspace_binary(package: &str, bin_name: &str, profile_dir: &Path) -> PathBuf {
    let root = workspace_root();
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(&root)
        .arg("build")
        .arg("--locked")
        .arg("-p")
        .arg(package)
        .arg("--bin")
        .arg(bin_name)
        .arg("--message-format=json-render-diagnostics");

    let profile = profile_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("debug");
    if profile == "release" {
        command.arg("--release");
    } else if profile != "debug" {
        command.args(["--profile", profile]);
    }

    let triple = profile_dir.parent().and_then(|dir| {
        let name = dir.file_name()?.to_str()?;
        (Some(name) == graphics_fixture_host_triple()).then(|| name.to_owned())
    });
    let target_root = match &triple {
        Some(_) => profile_dir
            .parent()
            .and_then(|dir| dir.parent())
            .unwrap_or(profile_dir),
        None => profile_dir.parent().unwrap_or(profile_dir),
    };
    command.arg("--target-dir").arg(target_root);
    if let Some(triple) = &triple {
        command.args(["--target", triple.as_str()]);
    }

    let output = command
        .output()
        .unwrap_or_else(|error| panic!("cannot run {}: {error}", env!("CARGO")));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "building {bin_name} ({package}) failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    for line in stdout.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        if message["target"]["name"] != bin_name {
            continue;
        }
        if let Some(executable) = message["executable"].as_str() {
            let executable = PathBuf::from(executable);
            return if executable.is_absolute() {
                executable
            } else {
                root.join(executable)
            };
        }
    }
    panic!(
        "cargo built {bin_name} but reported no executable\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

fn graphics_fixture_locator(default: &Path) -> PathBuf {
    default.with_file_name(".lyrel-graphics-fixture-path")
}

fn graphics_fixture_matches(path: &Path) -> bool {
    graphics_fixture_reported_identity(path).as_deref()
        == Some(GRAPHICS_FIXTURE_EXPECTED_IDENTITY.as_str())
}

fn graphics_fixture_discover(default: &Path) -> Option<PathBuf> {
    if default.is_file() && graphics_fixture_matches(default) {
        return Some(default.to_path_buf());
    }
    let located = PathBuf::from(std::fs::read_to_string(graphics_fixture_locator(default)).ok()?);
    (located != default && graphics_fixture_matches(&located)).then_some(located)
}

fn graphics_fixture_build(default: &Path) -> PathBuf {
    let profile_dir = default.parent().expect("fixture executable directory");
    std::fs::create_dir_all(profile_dir)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", profile_dir.display()));
    let lock_path = profile_dir.join(".lyrel-graphics-fixture-build.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap_or_else(|error| panic!("cannot open {}: {error}", lock_path.display()));
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        use fs2::FileExt as _;
        lock.lock_exclusive()
            .unwrap_or_else(|error| panic!("cannot lock {}: {error}", lock_path.display()));
    }
    let _ = &lock;
    if let Some(found) = graphics_fixture_discover(default) {
        return found;
    }
    let built = build_workspace_binary("lyrel-test-support", GRAPHICS_FIXTURE_BIN, profile_dir);
    let _ = std::fs::write(
        graphics_fixture_locator(default),
        built.to_string_lossy().as_bytes(),
    );
    built
}

/// Path to the verified `lyrel-graphics-fixture` binary.
pub fn bin() -> &'static Path {
    static BIN: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        if let Some(explicit) = std::env::var_os(GRAPHICS_FIXTURE_BIN_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
        {
            graphics_fixture_verify(&explicit);
            return explicit;
        }
        let default = graphics_fixture_default_path();
        let path = graphics_fixture_discover(&default)
            .unwrap_or_else(|| graphics_fixture_build(&default));
        graphics_fixture_verify(&path);
        path
    });
    BIN.as_path()
}

/// Locate (or build on demand) the `lyrel-runtime` and `lyrel-holder` binaries
/// matching the active Cargo profile.
pub fn next_binaries() -> (&'static Path, &'static Path) {
    static NEXT: std::sync::LazyLock<(PathBuf, PathBuf)> = std::sync::LazyLock::new(|| {
        let profile_dir = cargo_profile_dir();
        let ws_debug = workspace_root().join("target").join("debug");
        let locate = |env_key: &str, package: &str, bin_name: &str| {
            if let Some(explicit) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
                return PathBuf::from(explicit);
            }
            let exe = format!("{bin_name}{}", std::env::consts::EXE_SUFFIX);
            for dir in [&profile_dir, &ws_debug] {
                let candidate = dir.join(&exe);
                if candidate.is_file() {
                    return candidate;
                }
            }
            build_workspace_binary(package, bin_name, &profile_dir)
        };
        (
            locate("LYREL_RUNTIME_BIN", "lyrel-runtime", "lyrel-runtime"),
            locate("LYREL_HOLDER_BIN", "lyrel-holder", "lyrel-holder"),
        )
    });
    (NEXT.0.as_path(), NEXT.1.as_path())
}

/// Launch spec for running one of `lyrel-graphics-fixture`'s PTY producer modes
/// inside a real `lyrel-runtime + lyrel-holder` terminal.
pub fn graphics_fixture_launch(mode: &str, size: Size, cwd: Option<String>) -> Launch {
    Launch {
        argv: vec![bin().to_string_lossy().into_owned(), mode.to_owned()],
        cwd,
        size,
    }
}

/// A real `lyrel-runtime + lyrel-holder` pair in an isolated state directory,
/// speaking the production Next push protocol on `PUSH_ENDPOINT`
/// (`terminal-runtime-v2.json`).
pub struct NextRuntimeProcess {
    child: Child,
    /// The isolated temp sandbox (state directory is `self.state_dir()`).
    pub dir: tempfile::TempDir,
}

impl NextRuntimeProcess {
    pub fn start() -> Self {
        Self::start_with(|_, _| {})
    }

    pub fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    pub fn start_with(configure: impl FnOnce(&mut Command, &Path)) -> Self {
        let dir = tempfile::TempDir::new().expect("temp runtime state dir");
        let state = dir.path().join("state");
        let (runtime_bin, holder_bin) = next_binaries();
        let mut command = Command::new(runtime_bin);
        command
            .arg(&state)
            .arg(holder_bin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        configure(&mut command, &state);
        let mut child = command.spawn().expect("spawn lyrel-runtime");
        let endpoint = state.join(PUSH_ENDPOINT);
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                let mut err = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut stderr, &mut err);
                }
                panic!(
                    "lyrel-runtime ({}) with holder ({}) exited before publishing {PUSH_ENDPOINT}: {status}\nstderr: {err}",
                    runtime_bin.display(),
                    holder_bin.display()
                );
            }
            if endpoint.is_file() && PushClient::connect(&state).is_ok() {
                return Self { child, dir };
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!(
            "lyrel-runtime did not publish {} within 15s",
            endpoint.display()
        );
    }

    pub fn connect(&self) -> PushClient {
        PushClient::connect(&self.state_dir()).expect("connect PushClient to NextRuntimeProcess")
    }

    pub fn open_terminal(&self, launch: Launch) -> Terminal {
        let mut client = self.connect();
        match client
            .request(ClientRequest::Open(launch))
            .expect("open Next terminal")
        {
            ClientResponse::Opened(terminal) => terminal,
            other => panic!("expected ClientResponse::Opened, got {other:?}"),
        }
    }

    pub fn open_fixture_mode(&self, mode: &str, cwd: Option<String>) -> Terminal {
        self.open_terminal(graphics_fixture_launch(
            mode,
            Size { cols: 80, rows: 24 },
            cwd,
        ))
    }
}

impl Drop for NextRuntimeProcess {
    fn drop(&mut self) {
        if let Ok(mut client) = PushClient::connect(&self.state_dir()) {
            let _ = client.request(ClientRequest::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_runtime_process_starts_serves_push_v4_and_shuts_down_cleanly() {
        let runtime = NextRuntimeProcess::start();
        let mut client = runtime.connect();
        let listed = client
            .request(ClientRequest::List)
            .expect("List against live lyrel-runtime");
        assert!(matches!(listed, ClientResponse::Listed(ref list) if list.is_empty()));
    }
}
