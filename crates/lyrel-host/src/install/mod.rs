//! Automated remote deployment and upgrade for `lyrel-runtime + lyrel-holder`
//! (including Windows remote ConPTY unpacking and WSL bundled musl injection).
//!
//! Archive unpacking (`async_zip`) and HTTPS release fetching (`ureq`) are
//! feature-gated under `remote-install` so desktop editor/insights crates never
//! pull archive/HTTP stacks.

use std::fmt;
use std::io;
use std::time::{Duration, Instant};

pub use lyrel_foundation::asset::{self, RemotePaths, RemotePlatform, UnsupportedTarget};
pub use lyrel_foundation::checksums::{self, ChecksumError};
#[cfg(feature = "remote-install")]
pub use lyrel_foundation::proxy;

#[cfg(feature = "remote-install")]
pub mod download;
#[cfg(feature = "remote-install")]
pub mod package;
pub mod ssh_ops;
pub mod windows_host;
pub mod wsl;

/// POSIX single-quoting for remote `sh -c` commands.
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Wraps a POSIX command body in `sh -c <single-quoted>` so fish/csh/zsh
/// login shells never misparse POSIX syntax.
pub fn under_sh(script: &str) -> String {
    format!("sh -c {}", shell_quote(script))
}

pub const BINARY_MODE: u32 = 0o755;
pub const DIR_MODE: u32 = 0o700;

pub const NEXT_ROOT: &str = "next";
pub const READY: &str = "lyrel-next: ready";
pub const OFFLINE: &str = "lyrel-next: offline";
pub const TRANSFERRING: &str = "lyrel-next: transferring";

pub const UNIX_NAMES: &[&str] = &["lyrel-runtime", "lyrel-holder", "LICENSE.txt"];
pub const WINDOWS_NAMES: &[&str] = &[
    "lyrel-runtime.exe",
    "lyrel-holder.exe",
    "LICENSE.txt",
    "conpty.dll",
    "OpenConsole.exe",
    "LICENSE-ConPTY.txt",
];

const REMOTE_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const REMOTE_POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub status: Option<u32>,
    pub stdout: String,
    pub stderr: String,
}

impl ExecOutput {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    pub fn failure_reason(&self) -> String {
        let stderr = self.stderr.trim();
        if !stderr.is_empty() {
            return stderr.lines().next().unwrap_or(stderr).to_string();
        }
        match self.status {
            Some(code) => format!("exit status {code}"),
            None => "the command was killed before it reported a status".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteStat {
    pub size: u64,
    pub mode: u32,
    pub is_dir: bool,
}

pub trait RemoteOps: Send + Sync {
    fn home_dir(&self) -> Result<String, String>;
    fn run(&self, cmd: &str) -> Result<ExecOutput, String>;
    fn spawn_detached(&self, cmd: &str) -> Result<(), String>;
    fn stat(&self, path: &str) -> Result<Option<RemoteStat>, String>;
    fn mkdir(&self, path: &str) -> Result<(), String>;
    fn chmod(&self, path: &str, mode: u32) -> Result<(), String>;
    fn put(&self, path: &str, bytes: &[u8]) -> Result<(), String>;
    fn put_with_progress(
        &self,
        path: &str,
        bytes: &[u8],
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<(), String> {
        let result = self.put(path, bytes);
        if result.is_ok() {
            on_progress(bytes.len() as u64);
        }
        result
    }
    fn rename(&self, from: &str, to: &str) -> Result<(), String>;
    fn remove_file(&self, path: &str) -> Result<(), String>;
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>, String>;
}

pub trait AssetFetcher: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;

    fn get_with_progress(
        &self,
        url: &str,
        on_progress: &dyn Fn(u64, Option<u64>),
    ) -> Result<Vec<u8>, String> {
        let _ = on_progress;
        self.get(url)
    }
}

pub struct LoadedBinary {
    pub bytes: Vec<u8>,
    pub origin: String,
}

impl fmt::Debug for LoadedBinary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedBinary")
            .field("bytes", &format_args!("{} bytes", self.bytes.len()))
            .field("origin", &self.origin)
            .finish()
    }
}

/// Validated Windows server package layout kept for `package::unpack`.
pub struct WindowsServerPackage {
    pub server: Vec<u8>,
    pub companions: Vec<(&'static str, Vec<u8>)>,
}

impl WindowsServerPackage {
    pub fn total_bytes(&self) -> u64 {
        self.server.len() as u64
            + self
                .companions
                .iter()
                .map(|(_, bytes)| bytes.len() as u64)
                .sum::<u64>()
    }
}

pub trait ServerBinarySource: Send + Sync {
    fn load(&self, version: &str, asset: &'static str) -> Result<LoadedBinary, InstallError>;

    fn load_with_progress(
        &self,
        version: &str,
        asset: &'static str,
        on_progress: &dyn Fn(u64, Option<u64>),
    ) -> Result<LoadedBinary, InstallError> {
        let _ = on_progress;
        self.load(version, asset)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPhase {
    Downloading { done: u64, total: Option<u64> },
    Uploading { done: u64, total: u64 },
    Restarting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallDecision {
    Approve,
    Decline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRequest {
    pub host: String,
    pub version: String,
    pub asset: &'static str,
    pub source_url: String,
    pub remote_path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

pub trait InstallConfirm: Send + Sync {
    fn confirm(&self, request: &InstallRequest) -> InstallDecision;
}

pub struct AutoApprove;
impl InstallConfirm for AutoApprove {
    fn confirm(&self, _request: &InstallRequest) -> InstallDecision {
        InstallDecision::Approve
    }
}

pub trait InstallProgress: Send + Sync {
    fn report(&self, host: &str, phase: InstallPhase);
}

pub struct NoopProgress;
impl InstallProgress for NoopProgress {
    fn report(&self, _host: &str, _phase: InstallPhase) {}
}

#[derive(Debug)]
pub enum InstallError {
    NoHome(String),
    Probe(String),
    Unsupported(UnsupportedTarget),
    Download { url: String, reason: String },
    Checksum(ChecksumError),
    Package { asset: &'static str, reason: String },
    Declined { host: String, path: String },
    Write { path: String, reason: String },
    Startup(String),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHome(r) => write!(f, "cannot resolve remote home directory: {r}"),
            Self::Probe(r) => write!(f, "cannot probe remote platform: {r}"),
            Self::Unsupported(u) => write!(f, "unsupported remote platform: {u}"),
            Self::Download { url, reason } => write!(f, "failed to load `{url}`: {reason}"),
            Self::Checksum(e) => write!(f, "checksum verification failed: {e}"),
            Self::Package { asset, reason } => write!(f, "invalid package `{asset}`: {reason}"),
            Self::Declined { host, path } => {
                write!(f, "remote deployment on `{host}` at `{path}` was declined")
            }
            Self::Write { path, reason } => write!(f, "failed to stage `{path}`: {reason}"),
            Self::Startup(r) => write!(f, "remote Next Runtime startup failed: {r}"),
        }
    }
}

impl std::error::Error for InstallError {}

impl From<InstallError> for io::Error {
    fn from(e: InstallError) -> io::Error {
        let kind = match &e {
            InstallError::Unsupported(_) => io::ErrorKind::Unsupported,
            InstallError::Declined { .. } => io::ErrorKind::PermissionDenied,
            InstallError::Checksum(_) | InstallError::Package { .. } => io::ErrorKind::InvalidData,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, e.to_string())
    }
}

/// Downloads a verified release asset from GitHub Releases using `checksums.txt`.
pub struct ReleaseDownload<'a> {
    pub fetch: &'a dyn AssetFetcher,
}

impl ServerBinarySource for ReleaseDownload<'_> {
    fn load(&self, version: &str, asset: &'static str) -> Result<LoadedBinary, InstallError> {
        self.load_with_progress(version, asset, &|_, _| {})
    }

    fn load_with_progress(
        &self,
        version: &str,
        asset: &'static str,
        on_progress: &dyn Fn(u64, Option<u64>),
    ) -> Result<LoadedBinary, InstallError> {
        let manifest_url = asset::download_url(version, asset::CHECKSUMS_ASSET);
        let manifest_bytes = self
            .fetch
            .get(&manifest_url)
            .map_err(|reason| InstallError::Download {
                url: manifest_url.clone(),
                reason,
            })?;
        let manifest = String::from_utf8(manifest_bytes).map_err(|e| InstallError::Download {
            url: manifest_url,
            reason: e.to_string(),
        })?;
        let url = asset::download_url(version, asset);
        let bytes = self
            .fetch
            .get_with_progress(&url, on_progress)
            .map_err(|reason| InstallError::Download {
                url: url.clone(),
                reason,
            })?;
        checksums::verify(&manifest, asset, &bytes).map_err(InstallError::Checksum)?;
        Ok(LoadedBinary { bytes, origin: url })
    }
}

/// Result of deploying and starting `lyrel-runtime + lyrel-holder` on a remote host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployedRuntime {
    pub runtime_path: String,
    pub holder_path: String,
    pub state_dir: String,
    pub platform: RemotePlatform,
    pub installed_fresh: bool,
}

/// Automated deployer/upgrader for `lyrel-runtime + lyrel-holder` over any
/// [`RemoteOps`] transport (SSH, WSL, or test harness).
pub struct NextDeployer<'a> {
    pub ops: &'a dyn RemoteOps,
    pub confirm: &'a dyn InstallConfirm,
    pub progress: &'a dyn InstallProgress,
    pub bundled: wsl::BundledNextBinary,
    pub host: String,
    pub version: String,
    pub startup_timeout: Duration,
    pub poll_interval: Duration,
}

impl<'a> NextDeployer<'a> {
    pub fn new(ops: &'a dyn RemoteOps, host: impl Into<String>) -> Self {
        Self {
            ops,
            confirm: &AutoApprove,
            progress: &NoopProgress,
            bundled: wsl::BundledNextBinary::discover(),
            host: host.into(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            startup_timeout: REMOTE_STARTUP_TIMEOUT,
            poll_interval: REMOTE_POLL_INTERVAL,
        }
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    pub fn with_bundled(mut self, bundled: wsl::BundledNextBinary) -> Self {
        self.bundled = bundled;
        self
    }

    pub fn with_confirm(mut self, confirm: &'a dyn InstallConfirm) -> Self {
        self.confirm = confirm;
        self
    }

    pub fn with_progress(mut self, progress: &'a dyn InstallProgress) -> Self {
        self.progress = progress;
        self
    }

    /// Detects the remote OS/architecture, verifies or deploys the versioned
    /// `lyrel-runtime + lyrel-holder` release (including Windows ConPTY or WSL
    /// bundled musl assets), probes `--managed-probe`, and launches detached if
    /// offline.
    pub fn ensure(&self, fetch: &dyn AssetFetcher) -> io::Result<DeployedRuntime> {
        let home = self.ops.home_dir().map_err(InstallError::NoHome)?;
        let (platform, server_asset) = self.detect_target(&home)?;
        let package = asset::next_runtime_asset(server_asset).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "managed Next Runtime package unavailable for this platform",
            )
        })?;
        let paths = asset::remote_paths_on(platform, &home, 0, 0);
        let root = format!("{}/{NEXT_ROOT}", paths.bin_dir);
        let release = format!("{root}/{}", self.version);
        let state = format!("{root}/state");
        let names = match platform {
            RemotePlatform::Unix => UNIX_NAMES,
            RemotePlatform::Windows => WINDOWS_NAMES,
        };
        let runtime = format!("{release}/{}", names[0]);
        let holder = format!("{release}/{}", names[1]);

        let mut installed_fresh = false;
        if !installed(self.ops, &release, names, platform)? {
            let loaded = self.load_verified(fetch, package)?;
            let request = InstallRequest {
                host: self.host.clone(),
                version: self.version.clone(),
                asset: package,
                source_url: loaded.origin,
                remote_path: release.clone(),
                size_bytes: loaded.bytes.len() as u64,
                sha256: checksums::hex(&checksums::sha256(&loaded.bytes)),
            };
            let files = unpack(package, loaded.bytes, names)?;
            if self.confirm.confirm(&request) != InstallDecision::Approve {
                return Err(InstallError::Declined {
                    host: self.host.clone(),
                    path: release,
                }
                .into());
            }
            for dir in paths.dir_chain.iter().chain(std::iter::once(&root)) {
                self.ops.mkdir(dir).map_err(|reason| InstallError::Write {
                    path: dir.to_string(),
                    reason,
                })?;
            }
            if platform == RemotePlatform::Unix {
                self.ops
                    .chmod(&root, DIR_MODE)
                    .map_err(io::Error::other)?;
            }
            self.stage(platform, &release, names, files)?;
            installed_fresh = true;
        }
        let runtime_path = native(platform, &runtime)?;
        let holder_path = native(platform, &holder)?;
        let state_dir = native(platform, &state)?;
        self.ensure_running(platform, &runtime_path, &holder_path, &state_dir)?;
        Ok(DeployedRuntime {
            runtime_path,
            holder_path,
            state_dir,
            platform,
            installed_fresh,
        })
    }

    fn detect_target(&self, home: &str) -> Result<(RemotePlatform, &'static str), InstallError> {
        let platform = RemotePlatform::of_sftp_home(home);
        match platform {
            RemotePlatform::Windows => {
                let out = self
                    .ops
                    .run(&windows_host::probe_command())
                    .map_err(InstallError::Probe)?;
                let arch = windows_host::parse_probe(&out.stdout).ok_or_else(|| {
                    InstallError::Probe(format!(
                        "Windows probe returned no recognized architecture: {}",
                        out.stdout.trim()
                    ))
                })?;
                let server_asset =
                    asset::asset_for_windows_arch(&arch).map_err(InstallError::Unsupported)?;
                Ok((RemotePlatform::Windows, server_asset))
            }
            RemotePlatform::Unix => {
                let out = self
                    .ops
                    .run(&under_sh("uname -s -m"))
                    .map_err(InstallError::Probe)?;
                if !out.success() {
                    return Err(InstallError::Probe(out.failure_reason()));
                }
                let server_asset =
                    asset::asset_for_uname(&out.stdout).map_err(InstallError::Unsupported)?;
                Ok((RemotePlatform::Unix, server_asset))
            }
        }
    }

    fn load_verified(
        &self,
        fetch: &dyn AssetFetcher,
        package: &'static str,
    ) -> Result<LoadedBinary, InstallError> {
        if let Some(path) = self.bundled.locate(package) {
            let manifest = path.with_file_name(asset::CHECKSUMS_ASSET);
            let checked =
                std::fs::read_to_string(&manifest).map_err(|error| InstallError::Download {
                    url: manifest.display().to_string(),
                    reason: error.to_string(),
                })?;
            let loaded = self.bundled.load(&self.version, package)?;
            checksums::verify(&checked, package, &loaded.bytes)
                .map_err(InstallError::Checksum)?;
            return Ok(loaded);
        }
        ReleaseDownload { fetch }.load_with_progress(&self.version, package, &|done, total| {
            self.progress
                .report(&self.host, InstallPhase::Downloading { done, total });
        })
    }

    fn stage(
        &self,
        platform: RemotePlatform,
        release: &str,
        names: &[&str],
        files: PackageFiles,
    ) -> io::Result<()> {
        let staging = format!("{release}.staging-{}", uuid::Uuid::new_v4());
        self.ops.mkdir(&staging).map_err(io::Error::other)?;
        let result = (|| {
            match platform {
                RemotePlatform::Unix => self
                    .ops
                    .chmod(&staging, DIR_MODE)
                    .map_err(io::Error::other)?,
                RemotePlatform::Windows => {
                    self.ops
                        .mkdir(&format!("{staging}/conpty"))
                        .map_err(io::Error::other)?;
                    self.ops
                        .mkdir(&format!("{staging}/{}", conpty_dir()))
                        .map_err(io::Error::other)?;
                }
            }
            let total: u64 = files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
            let mut done = 0u64;
            for (name, bytes) in files {
                let dest = package_path(platform, &staging, name);
                let base_done = done;
                self.ops
                    .put_with_progress(&dest, &bytes, &|written| {
                        self.progress.report(
                            &self.host,
                            InstallPhase::Uploading {
                                done: base_done + written,
                                total,
                            },
                        );
                    })
                    .map_err(|reason| InstallError::Write {
                        path: dest.clone(),
                        reason,
                    })?;
                done += bytes.len() as u64;
                if platform == RemotePlatform::Unix && name.starts_with("lyrel-") {
                    self.ops
                        .chmod(&dest, BINARY_MODE)
                        .map_err(io::Error::other)?;
                }
            }
            match self.ops.rename(&staging, release) {
                Ok(()) => Ok(()),
                Err(_) if installed(self.ops, release, names, platform)? => Ok(()),
                Err(reason) => Err(InstallError::Write {
                    path: release.into(),
                    reason,
                }
                .into()),
            }
        })();

        let cleanup = match platform {
            RemotePlatform::Unix => under_sh(&format!("rm -rf -- {}", shell_quote(&staging))),
            RemotePlatform::Windows => windows_host::powershell(
                "next-clean-staging",
                &format!(
                    "Remove-Item -LiteralPath {} -Recurse -Force -ErrorAction SilentlyContinue",
                    windows_host::ps_quote(&native(platform, &staging)?),
                ),
            ),
        };
        let _ = self.ops.run(&cleanup);
        result
    }

    fn ensure_running(
        &self,
        platform: RemotePlatform,
        runtime: &str,
        holder: &str,
        state: &str,
    ) -> io::Result<()> {
        let probe = match platform {
            RemotePlatform::Unix => under_sh(&format!(
                "{} {} --managed-probe",
                shell_quote(runtime),
                shell_quote(state)
            )),
            RemotePlatform::Windows => windows_host::powershell(
                "next-probe",
                &format!(
                    "& {} {} --managed-probe; exit $LASTEXITCODE",
                    windows_host::ps_quote(runtime),
                    windows_host::ps_quote(state),
                ),
            ),
        };
        let status = || -> io::Result<String> {
            let out = self.ops.run(&probe).map_err(io::Error::other)?;
            if !out.success() {
                return Err(io::Error::other(format!(
                    "managed Runtime probe failed: {}",
                    out.failure_reason()
                )));
            }
            out.stdout
                .lines()
                .find(|line| matches!(*line, READY | OFFLINE | TRANSFERRING))
                .map(str::to_owned)
                .ok_or_else(|| {
                    io::Error::other("managed Runtime probe returned no recognized status")
                })
        };
        let started = Instant::now();
        let mut launched = false;
        while started.elapsed() < self.startup_timeout {
            match status()?.as_str() {
                READY => return Ok(()),
                OFFLINE if !launched => {
                    self.progress.report(&self.host, InstallPhase::Restarting);
                    let launch = match platform {
                        RemotePlatform::Unix => under_sh(&format!(
                            "umask 077; nohup {} {} {} </dev/null >>{} 2>&1 &",
                            shell_quote(runtime),
                            shell_quote(state),
                            shell_quote(holder),
                            shell_quote(&format!("{state}.startup.log")),
                        )),
                        RemotePlatform::Windows => {
                            windows_host::next_runtime_launch(runtime, state, holder)
                        }
                    };
                    self.ops.spawn_detached(&launch).map_err(io::Error::other)?;
                    launched = true;
                }
                OFFLINE | TRANSFERRING => {}
                _ => unreachable!("status checks the three probe responses"),
            }
            std::thread::sleep(self.poll_interval);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("managed Runtime did not become ready; see {state}.startup.log on the host"),
        ))
    }
}

type PackageFiles = Vec<(&'static str, Vec<u8>)>;

#[cfg(feature = "remote-install")]
fn unpack(
    asset: &'static str,
    bytes: Vec<u8>,
    names: &[&'static str],
) -> Result<PackageFiles, InstallError> {
    package::unpack_flat(asset, bytes, names)
}

#[cfg(not(feature = "remote-install"))]
fn unpack(
    asset: &'static str,
    _: Vec<u8>,
    _: &[&'static str],
) -> Result<PackageFiles, InstallError> {
    Err(InstallError::Package {
        asset,
        reason: "enable remote-install feature on lyrel-host to unpack a Next Runtime archive"
            .into(),
    })
}

pub fn package_path(platform: RemotePlatform, dir: &str, name: &str) -> String {
    if platform == RemotePlatform::Windows
        && matches!(
            name,
            "conpty.dll" | "OpenConsole.exe" | "LICENSE-ConPTY.txt"
        )
    {
        format!("{dir}/{}/{name}", conpty_dir())
    } else {
        format!("{dir}/{name}")
    }
}

pub fn conpty_dir() -> String {
    lyrel_conpty::runtime_directory(std::path::Path::new(""))
        .to_string_lossy()
        .replace('\\', "/")
}

fn runnable(platform: RemotePlatform, stat: RemoteStat) -> bool {
    match platform {
        RemotePlatform::Windows => true,
        RemotePlatform::Unix => stat.mode == 0 || (stat.mode & 0o111) != 0,
    }
}

fn installed(
    ops: &dyn RemoteOps,
    dir: &str,
    names: &[&str],
    platform: RemotePlatform,
) -> io::Result<bool> {
    for &name in names {
        let path = package_path(platform, dir, name);
        let exists = ops
            .stat(&path)
            .map_err(io::Error::other)?
            .is_some_and(|stat| {
                !stat.is_dir
                    && stat.size != 0
                    && (!name.starts_with("lyrel-") || runnable(platform, stat))
            });
        if !exists {
            return Ok(false);
        }
    }
    Ok(true)
}

fn native(platform: RemotePlatform, path: &str) -> io::Result<String> {
    match platform {
        RemotePlatform::Unix if path.starts_with('/') => Ok(path.into()),
        RemotePlatform::Windows => asset::windows_native_path(path)
            .ok_or_else(|| io::Error::other("invalid managed Runtime Windows path")),
        _ => Err(io::Error::other("invalid managed Runtime home directory")),
    }
}
