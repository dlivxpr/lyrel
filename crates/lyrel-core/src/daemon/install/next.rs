//! Installation and startup of the managed terminal Runtime on an authenticated SSH host.
use std::io;
use std::sync::Arc;
use std::time::Instant;

use super::{
    AssetFetcher, InstallDecision, InstallError, InstallPhase, InstallRequest, Installer,
    RemoteOps, RemotePlatform, ServerBinarySource, windows_host, wsl,
};
use super::{asset, checksums, install_confirm, install_progress, shell_quote, under_sh};
use crate::daemon::ssh::SshConnection;

const NEXT_ROOT: &str = "next";
const READY: &str = "lyrel-next: ready";
const OFFLINE: &str = "lyrel-next: offline";
const TRANSFERRING: &str = "lyrel-next: transferring";
const UNIX_NAMES: &[&str] = &["lyrel-runtime", "lyrel-holder", "LICENSE.txt"];
const WINDOWS_NAMES: &[&str] = &[
    "lyrel-runtime.exe",
    "lyrel-holder.exe",
    "LICENSE.txt",
    "conpty.dll",
    "OpenConsole.exe",
    "LICENSE-ConPTY.txt",
];

pub(crate) fn ensure(conn: &Arc<SshConnection>) -> io::Result<(String, String)> {
    let ops = super::ssh_ops::SshRemoteOps::new(conn.clone());
    let fetch = super::default_fetcher();
    let confirm = install_confirm();
    let installer = Installer::new(&ops, fetch.as_ref(), confirm.as_ref(), conn.key().as_str());
    ensure_on(&installer, fetch.as_ref())
}

fn ensure_on(installer: &Installer<'_>, fetch: &dyn AssetFetcher) -> io::Result<(String, String)> {
    let (platform, server_asset) = installer.detect_target()?;
    let package = asset::next_runtime_asset(server_asset).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "managed Runtime package unavailable for this SSH platform",
        )
    })?;
    let home = installer.ops.home_dir().map_err(InstallError::NoHome)?;
    installer.check_platform(platform, &home)?;
    let paths = installer.paths_for(platform, &home);
    let root = format!("{}/{NEXT_ROOT}", paths.bin_dir);
    let release = format!("{root}/{}", installer.version);
    let state = format!("{root}/state");
    let names = match platform {
        RemotePlatform::Unix => UNIX_NAMES,
        RemotePlatform::Windows => WINDOWS_NAMES,
    };
    let runtime = format!("{release}/{}", names[0]);
    let holder = format!("{release}/{}", names[1]);
    if !installed(installer.ops, &release, names, platform)? {
        let loaded = load_verified(installer, fetch, package)?;
        let request = InstallRequest {
            host: installer.host.clone(),
            version: installer.version.clone(),
            asset: package,
            source_url: loaded.origin,
            remote_path: release.clone(),
            size_bytes: loaded.bytes.len() as u64,
            sha256: checksums::hex(&checksums::sha256(&loaded.bytes)),
        };
        let files = unpack(package, loaded.bytes, names)?;
        if installer.confirm.confirm(&request) != InstallDecision::Approve {
            return Err(InstallError::Declined {
                host: installer.host.clone(),
                path: release,
            }
            .into());
        }
        for dir in paths.dir_chain.iter().chain(std::iter::once(&root)) {
            installer
                .ops
                .mkdir(dir)
                .map_err(|reason| InstallError::Write {
                    path: dir.clone(),
                    reason,
                })?;
        }
        if platform == RemotePlatform::Unix {
            installer
                .ops
                .chmod(&root, super::DIR_MODE)
                .map_err(io::Error::other)?;
        }
        stage(installer, platform, &release, names, files)?;
    }
    let runtime = native(platform, &runtime)?;
    let holder = native(platform, &holder)?;
    let state = native(platform, &state)?;
    ensure_running(installer, platform, &runtime, &holder, &state)?;
    Ok((runtime, state))
}

fn load_verified(
    installer: &Installer<'_>,
    fetch: &dyn AssetFetcher,
    package: &'static str,
) -> Result<super::LoadedBinary, InstallError> {
    let bundled = wsl::BundledServerBinary::discover();
    if let Some(path) = bundled.locate(package) {
        let manifest = path.with_file_name(asset::CHECKSUMS_ASSET);
        let checked =
            std::fs::read_to_string(&manifest).map_err(|error| InstallError::Download {
                url: manifest.display().to_string(),
                reason: error.to_string(),
            })?;
        let loaded = bundled.load(&installer.version, package)?;
        checksums::verify(&checked, package, &loaded.bytes).map_err(InstallError::Checksum)?;
        return Ok(loaded);
    }
    let progress = install_progress();
    super::ReleaseDownload { fetch }.load_with_progress(
        &installer.version,
        package,
        &|done, total| {
            progress.report(&installer.host, InstallPhase::Downloading { done, total });
        },
    )
}

type PackageFiles = Vec<(&'static str, Vec<u8>)>;

#[cfg(feature = "remote-install")]
fn unpack(
    asset: &'static str,
    bytes: Vec<u8>,
    names: &[&'static str],
) -> Result<PackageFiles, InstallError> {
    super::package::unpack_flat(asset, bytes, names)
}

#[cfg(not(feature = "remote-install"))]
fn unpack(
    asset: &'static str,
    _: Vec<u8>,
    _: &[&'static str],
) -> Result<PackageFiles, InstallError> {
    Err(InstallError::Package {
        asset,
        reason: "enable remote-install to deploy a Next Runtime package".into(),
    })
}

fn package_path(platform: RemotePlatform, dir: &str, name: &str) -> String {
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

fn conpty_dir() -> String {
    crate::conpty_files::runtime_directory(std::path::Path::new(""))
        .to_string_lossy()
        .replace('\\', "/")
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
                    && (!name.starts_with("lyrel-") || super::runnable(platform, stat))
            });
        if !exists {
            return Ok(false);
        }
    }
    Ok(true)
}

fn stage(
    installer: &Installer<'_>,
    platform: RemotePlatform,
    release: &str,
    names: &[&str],
    files: PackageFiles,
) -> io::Result<()> {
    let ops = installer.ops;
    let staging = format!("{release}.staging-{}", uuid::Uuid::new_v4());
    ops.mkdir(&staging).map_err(io::Error::other)?;
    let result = (|| {
        match platform {
            RemotePlatform::Unix => ops
                .chmod(&staging, super::DIR_MODE)
                .map_err(io::Error::other)?,
            RemotePlatform::Windows => {
                ops.mkdir(&format!("{staging}/conpty"))
                    .map_err(io::Error::other)?;
                ops.mkdir(&format!("{staging}/{}", conpty_dir()))
                    .map_err(io::Error::other)?;
            }
        }
        let total = files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
        let mut done = 0;
        for (name, bytes) in files {
            let dest = package_path(platform, &staging, name);
            installer.upload(&dest, &bytes, done, total)?;
            done += bytes.len() as u64;
            if platform == RemotePlatform::Unix && name.starts_with("lyrel-") {
                ops.chmod(&dest, super::BINARY_MODE)
                    .map_err(io::Error::other)?;
            }
        }
        match ops.rename(&staging, release) {
            Ok(()) => Ok(()),
            Err(_) if installed(ops, release, names, platform)? => Ok(()),
            Err(reason) => Err(InstallError::Write {
                path: release.into(),
                reason,
            }
            .into()),
        }
    })();
    // The name is unique to this attempt. A failed transfer must not expose
    // half of a release or leave a copy behind under that name.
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
    let _ = ops.run(&cleanup);
    result
}

fn native(platform: RemotePlatform, path: &str) -> io::Result<String> {
    match platform {
        RemotePlatform::Unix if path.starts_with('/') => Ok(path.into()),
        RemotePlatform::Windows => asset::windows_native_path(path)
            .ok_or_else(|| io::Error::other("invalid managed Runtime Windows path")),
        _ => Err(io::Error::other("invalid managed Runtime home directory")),
    }
}

fn ensure_running(
    installer: &Installer<'_>,
    platform: RemotePlatform,
    runtime: &str,
    holder: &str,
    state: &str,
) -> io::Result<()> {
    let ops = installer.ops;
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
        let out = ops.run(&probe).map_err(io::Error::other)?;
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
            .ok_or_else(|| io::Error::other("managed Runtime probe returned no recognized status"))
    };
    let started = Instant::now();
    let mut launched = false;
    while started.elapsed() < installer.startup_timeout {
        match status()?.as_str() {
            READY => return Ok(()),
            OFFLINE if !launched => {
                install_progress().report(&installer.host, InstallPhase::Restarting);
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
                ops.spawn_detached(&launch).map_err(io::Error::other)?;
                launched = true;
            }
            OFFLINE | TRANSFERRING => {}
            _ => unreachable!("status checks the three probe responses"),
        }
        std::thread::sleep(installer.poll_interval);
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("managed Runtime did not become ready; see {state}.startup.log on the SSH host"),
    ))
}
