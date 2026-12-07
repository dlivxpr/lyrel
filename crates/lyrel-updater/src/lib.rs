//! The standalone updater's library half: the single authoritative owner of
//! the update contract shared by the GUI's update coordinator
//! (`lyrel::core::update`) and the `lyrel-updater` executable.
//!
//! Everything that used to be copy-pasted between the two sides lives here:
//! the installation-layout markers and backup naming (`markers`), the
//! `VerifyPlan`/`InstallPlan` argv construction and parsing (the platform
//! modules), and the terminal `UpdateOutcome` record the helper leaves for
//! the next GUI launch. The executable in `main.rs` is a thin dispatch over
//! the platform modules; the GUI links only this library.

pub mod outcome;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(target_os = "macos", test))]
mod macos_verify;
#[cfg(target_os = "windows")]
pub mod markers;
#[cfg(target_os = "windows")]
pub mod windows;

/// Contract tests at the shared public seam, run by the library test target
/// so `cargo test -p lyrel-updater --lib` alone exercises the whole contract
/// (see #324's acceptance). Everything inside drives only this crate's public
/// interface — the same surface the GUI update coordinator builds plans
/// through and the `lyrel-updater` executable parses them with.
#[cfg(test)]
mod contract_tests;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::ffi::OsString;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::path::PathBuf;

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub const HEALTH_FILE_ARG: &str = "--update-health-file";

#[cfg(any(target_os = "macos", target_os = "windows"))]
const PUSH_ENDPOINT_FILE: &str = "terminal-runtime-v2.json";
#[cfg(any(target_os = "macos", target_os = "windows"))]
const LEGACY_NEXT_ENDPOINT_FILE: &str = "terminal-runtime-v1.json";

/// Candidate local Next runtime state directories for the current configuration.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn next_runtime_state_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(env_dir) = std::env::var_os("LYREL_NEXT_STATE_DIR")
        && !env_dir.is_empty()
    {
        dirs.push(PathBuf::from(env_dir));
    }
    if let Some(base) = lyrel_foundation::core::config::config_dir_path() {
        for candidate in [base.join("next-terminal"), base.join("next"), base] {
            if !dirs.contains(&candidate) {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn has_runtime_endpoint(state_dir: &Path) -> bool {
    state_dir.join(PUSH_ENDPOINT_FILE).is_file()
        || state_dir.join(LEGACY_NEXT_ENDPOINT_FILE).is_file()
}

/// Verifies that the Next `lyrel-runtime` serving `state_dir` accepts a
/// compatible `lyrel-client` connection and answers `ClientRequest::List`.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn check_runtime_health(state_dir: &Path) -> Result<(), String> {
    use lyrel_wire::terminal::{ClientRequest, ClientResponse};

    let response = match lyrel_client::PushClient::connect(state_dir) {
        Ok(mut client) => client.request(ClientRequest::List),
        Err(push_err) => match lyrel_client::Client::connect(state_dir) {
            Ok(mut client) => client.request(ClientRequest::List),
            Err(legacy_err) => {
                return Err(format!(
                    "connecting to Next runtime at {}: {push_err} (fallback: {legacy_err})",
                    state_dir.display()
                ));
            }
        },
    };
    match response {
        Ok(ClientResponse::Listed(_)) => Ok(()),
        Ok(other) => Err(format!("unexpected Next runtime health reply: {other:?}")),
        Err(error) => Err(error.to_string()),
    }
}

/// Triggers a planned handover on the Next `lyrel-runtime` serving `state_dir`
/// so it persists its transfer record and exits while keeping all live
/// `lyrel-holder` processes running and locked on disk.
///
/// Returns `Ok(true)` if a running runtime completed handover, or `Ok(false)`
/// if no live runtime endpoint was active in `state_dir`.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn request_runtime_handover(state_dir: &Path) -> Result<bool, String> {
    use lyrel_wire::terminal::{ClientRequest, ClientResponse};
    use std::time::{Duration, Instant};

    if !has_runtime_endpoint(state_dir) {
        return Ok(false);
    }

    let response = match lyrel_client::PushClient::connect(state_dir) {
        Ok(mut client) => client.request(ClientRequest::Handover),
        Err(_) => match lyrel_client::Client::connect(state_dir) {
            Ok(mut client) => client.request(ClientRequest::Handover),
            // A stale endpoint file left by a previously exited runtime does
            // not hold any live runtime process.
            Err(_) => return Ok(false),
        },
    };

    match response {
        Ok(ClientResponse::Transferred { .. }) => {
            // Wait briefly for the retiring runtime to remove its endpoint
            // before the replacement app launches and claims live Holders.
            let deadline = Instant::now() + Duration::from_secs(5);
            while has_runtime_endpoint(state_dir) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(true)
        }
        Ok(ClientResponse::HandoverBlocked { blockers }) => Err(format!(
            "Next runtime planned handover blocked by {} issue(s)",
            blockers.len()
        )),
        Ok(other) => Err(format!(
            "unexpected Next runtime handover reply: {other:?}"
        )),
        Err(error) => Err(format!("requesting Next runtime handover: {error}")),
    }
}

/// Triggers planned handover on any live local Next `lyrel-runtime` under the
/// active configuration directory.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn request_local_runtime_handover() -> Result<bool, String> {
    let mut handed_over = false;
    for dir in next_runtime_state_dirs() {
        if request_runtime_handover(&dir)? {
            handed_over = true;
        }
    }
    Ok(handed_over)
}

/// Called by the replacement GUI after opening its window. The running GUI
/// speaks the release's own Next protocol and verifies the local `lyrel-runtime`.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn report_launch_health(path: &Path) {
    let candidates = next_runtime_state_dirs();
    let active = candidates.iter().find(|dir| has_runtime_endpoint(dir));
    let health = match active {
        Some(dir) => check_runtime_health(dir),
        None => match candidates.first() {
            Some(dir) => check_runtime_health(dir),
            None => Err("Next runtime configuration directory is unavailable".to_string()),
        },
    };
    write_health_receipt(path, health);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn write_health_receipt(path: &Path, health: Result<(), String>) {
    use std::io::Write as _;

    let receipt = outcome::UpdateOutcome {
        version: env!("CARGO_PKG_VERSION").to_string(),
        ok: health.is_ok(),
        detail: health.err(),
    };
    // The updater owns a fresh private directory. Never overwrite a path
    // supplied to the GUI by a caller's environment.
    if let Ok(bytes) = serde_json::to_vec(&receipt)
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    {
        let _ = file.write_all(&bytes);
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn launch_and_check(
    command: &mut std::process::Command,
    check: Option<(&str, &Path)>,
) -> Result<(), String> {
    use std::time::{Duration, Instant};

    let receipt_dir = check.and_then(|(_, log)| match tempfile::tempdir() {
        Ok(dir) => Some(dir),
        Err(error) => {
            log_line(
                log,
                &format!("creating the relaunch health directory: {error}"),
            );
            None
        }
    });
    let receipt = receipt_dir
        .as_ref()
        .map(|dir| dir.path().join("ready.json"));
    if let Some(path) = &receipt {
        command.arg(HEALTH_FILE_ARG).arg(path);
    }
    let mut child = command.spawn().map_err(|error| {
        format!(
            "launching {}: {error}",
            command.get_program().to_string_lossy()
        )
    })?;
    std::thread::sleep(Duration::from_secs(1));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Err(format!("the relaunched app exited with {status}")),
            Ok(None) => (),
            Err(error) => {
                // An observation error does not establish that the process
                // has exited. The installation may still be in use.
                if let Some((_, log)) = check {
                    log_line(log, &format!("checking the relaunched app: {error}"));
                }
                return Ok(());
            }
        }
        let (Some((expected, log)), Some(path)) = (check, receipt.as_deref()) else {
            return Ok(());
        };
        if let Ok(Some(health)) = outcome::read_outcome(path) {
            if health.version != expected.strip_prefix('v').unwrap_or(expected) {
                log_line(
                    log,
                    &format!(
                        "relaunch reported GUI version {}, expected {expected}",
                        health.version
                    ),
                );
            } else if health.ok {
                log_line(
                    log,
                    "replacement GUI opened and its local daemon answered with compatible protocols",
                );
            } else {
                log_line(
                    log,
                    &format!(
                        "replacement GUI opened, but its daemon check failed: {}",
                        health.detail.as_deref().unwrap_or("unknown error")
                    ),
                );
            }
            return Ok(());
        }
        // A living GUI may be slow, waiting for user consent to restart an
        // incompatible daemon, or predate the receipt. Never overwrite its
        // binaries or stop its sessions on that evidence alone.
        if Instant::now() >= deadline {
            log_line(
                log,
                "replacement GUI is running, but readiness was not confirmed within the startup window",
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The named options every install verb accepts after its positional
/// arguments.
///
/// Everything the caller needs the updater process to know travels this way —
/// never through the environment. An elevated (UAC) child does not inherit
/// the spawning GUI's environment, so a `LYREL_CONFIG_DIR` set there would
/// silently fall back to the *administrator's* config directory under an
/// over-the-shoulder elevation (#504).
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailOptions {
    pub config_dir: Option<PathBuf>,
    pub result_file: Option<PathBuf>,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl TailOptions {
    /// The flags in the canonical order the GUI emits them.
    pub fn argv(&self) -> Vec<OsString> {
        let mut args = Vec::new();
        if let Some(dir) = &self.config_dir {
            args.push(OsString::from("--config-dir"));
            args.push(dir.as_os_str().to_os_string());
        }
        if let Some(outcome) = &self.result_file {
            args.push(OsString::from("--result-file"));
            args.push(outcome.as_os_str().to_os_string());
        }
        args
    }

    /// Parses the two flags this type owns out of `args`, consuming them.
    /// Returns `Ok(false)` when `flag` is neither, leaving `args` untouched
    /// past it.
    pub(crate) fn parse_flag(
        &mut self,
        flag: &str,
        args: &mut impl Iterator<Item = OsString>,
        usage: impl Fn() -> String,
    ) -> Result<bool, String> {
        match flag {
            "--config-dir" => self.config_dir = Some(next_path(args, &usage)?),
            "--result-file" => self.result_file = Some(next_path(args, &usage)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Applies the config-directory override to this process and re-exports
    /// it for the children this process spawns. Callers invoke this only
    /// once argument parsing has finished, before any thread exists.
    pub fn apply(&self) {
        if let Some(dir) = &self.config_dir {
            apply_config_dir(dir);
        }
    }
}

/// The override the `--config-dir` argument carries: this process answers for
/// the caller's config directory, and so does every child it spawns — the
/// relaunched app above all.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn apply_config_dir(dir: &Path) {
    lyrel_foundation::core::config::set_config_dir(dir.to_path_buf());
    // Re-exported so children of this process keep answering for the same
    // config directory. Safe here: argument parsing runs before any thread
    // exists.
    unsafe { std::env::set_var("LYREL_CONFIG_DIR", dir) };
}

/// The terminal outcome of the attempt, for the next GUI launch to merge into
/// the update state (#540). Best-effort: a result that cannot be recorded
/// goes to the log like every other updater detail. On paths that relaunch
/// the previous app this runs *before* the relaunch, so the GUI finds the
/// outcome already on disk when it starts.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn report_outcome(
    result_file: Option<&Path>,
    log: &Path,
    version: &str,
    result: &Result<(), String>,
) {
    let Some(path) = result_file else { return };
    let outcome = outcome::UpdateOutcome {
        version: version.to_string(),
        ok: result.is_ok(),
        detail: result.as_ref().err().cloned(),
    };
    if let Err(error) = outcome::write_outcome(path, &outcome) {
        log_line(
            log,
            &format!(
                "could not record the update outcome at {}: {error}",
                path.display()
            ),
        );
    }
}

/// One line on a best-effort log; both platform modules share it so the log
/// format stays uniform.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn log_line(path: &Path, message: &str) {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{message}");
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn next_path(
    args: &mut impl Iterator<Item = OsString>,
    usage: impl Fn() -> String,
) -> Result<PathBuf, String> {
    args.next().map(PathBuf::from).ok_or_else(usage)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn next_string(
    args: &mut impl Iterator<Item = OsString>,
    usage: impl Fn() -> String,
) -> Result<String, String> {
    args.next()
        .and_then(|arg| arg.into_string().ok())
        .ok_or_else(usage)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn next_pid(
    args: &mut impl Iterator<Item = OsString>,
    usage: impl Fn() -> String,
) -> Result<u32, String> {
    next_string(args, usage)?
        .parse::<u32>()
        .map_err(|_| "parent pid is not an unsigned integer".to_string())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn reject_extra(
    args: &mut impl Iterator<Item = OsString>,
    usage: impl Fn() -> String,
) -> Result<(), String> {
    if args.next().is_some() {
        Err(usage())
    } else {
        Ok(())
    }
}

/// What `capabilities` prints, one per line — the verbs the GUI requires
/// before it points a UAC prompt at the installed updater. An updater that
/// predates the verbs never prints them.
#[cfg(target_os = "windows")]
pub const ELEVATION_CAPABILITIES: [&str; 3] =
    ["elevated-stage", "install-elevated", "relaunch-watcher"];

/// Whether a `capabilities` answer covers the elevation chain. The pure half
/// of the GUI's probe, kept next to the list this crate prints so the two
/// cannot drift apart.
#[cfg(target_os = "windows")]
pub fn capabilities_cover_elevation(stdout: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(stdout) else {
        return false;
    };
    let tokens: std::collections::HashSet<&str> = text.lines().map(str::trim).collect();
    ELEVATION_CAPABILITIES
        .iter()
        .all(|capability| tokens.contains(capability))
}

#[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
mod tests {
    use super::*;

    /// The tail flags round-trip through the same parser the executable's
    /// verbs use (each platform's TailOptions composes this one).
    #[test]
    fn tail_options_round_trip_through_argv_and_parse() {
        let options = TailOptions {
            config_dir: Some(PathBuf::from("/tmp/lyrel cfg")),
            result_file: Some(PathBuf::from("/tmp/lyrel cfg/update-outcome.json")),
        };
        let argv = options.argv();
        assert_eq!(
            argv,
            [
                OsString::from("--config-dir"),
                OsString::from("/tmp/lyrel cfg"),
                OsString::from("--result-file"),
                OsString::from("/tmp/lyrel cfg/update-outcome.json"),
            ]
        );

        let mut parsed = TailOptions::default();
        let mut args = argv.into_iter();
        while let Some(flag) = args.next() {
            assert!(
                parsed
                    .parse_flag(flag.to_str().unwrap(), &mut args, || "usage".to_string())
                    .unwrap(),
                "every emitted flag is recognised"
            );
        }
        assert_eq!(parsed, options);
        // Each flag stands alone; a machine with no resolvable config dir
        // simply passes neither, which is the updater's default.
        assert!(TailOptions::default().argv().is_empty());
    }

    #[test]
    fn runtime_handover_is_a_no_op_without_a_live_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(request_runtime_handover(dir.path()).unwrap(), false);

        // A stale endpoint file pointing to nothing also succeeds as a no-op.
        std::fs::write(dir.path().join(PUSH_ENDPOINT_FILE), b"{}").unwrap();
        assert_eq!(request_runtime_handover(dir.path()).unwrap(), false);
    }

    #[test]
    fn runtime_health_check_fails_when_no_runtime_is_listening() {
        let dir = tempfile::tempdir().unwrap();
        let err = check_runtime_health(dir.path()).unwrap_err();
        assert!(err.contains("connecting to Next runtime"), "{err}");
    }
}
