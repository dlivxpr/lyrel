//! Local `lyrel-runtime` status query and graceful restart helpers.

use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use lyrel_client::PushClient;
use lyrel_wire::push::RuntimeStatusInfo;

/// Queries the currently running local `lyrel-runtime` without spawning one.
#[allow(dead_code)]
pub fn local_runtime_status() -> Option<RuntimeStatusInfo> {
    let state = lyrel_foundation::runtime_helpers::runtime_state_dir()?;
    let mut client = PushClient::prefer_current(&state).ok()??;
    client.runtime_status().ok()
}

/// Gracefully shuts down the currently running local `lyrel-runtime`, if any.
///
/// Returns `Ok(true)` if a running runtime was shut down and released its
/// endpoint file, or `Ok(false)` if no local runtime was reachable.
#[allow(dead_code)]
pub fn shutdown_local_runtime() -> Result<bool> {
    let state = lyrel_foundation::runtime_helpers::runtime_state_dir()
        .context("no Lyrel runtime state directory")?;
    shutdown_local_runtime_in(&state)
}

/// Gracefully restarts the local `lyrel-runtime` in the default state directory
/// and returns the fresh runtime's [`RuntimeStatusInfo`].
///
/// If a local runtime is currently running, sends `shutdown_runtime()`, waits
/// for the retiring runtime to remove its `push-endpoint` file, spawns a new
/// local runtime instance, and queries its status.
#[allow(dead_code)]
pub fn restart_local_runtime() -> Result<RuntimeStatusInfo> {
    let state = lyrel_foundation::runtime_helpers::runtime_state_dir()
        .context("no Lyrel runtime state directory")?;
    restart_local_runtime_in(&state)
}

/// Gracefully restarts the local `lyrel-runtime` for a specific `state`
/// directory and returns the fresh runtime's [`RuntimeStatusInfo`].
#[allow(dead_code)]
pub fn restart_local_runtime_in(state: &Path) -> Result<RuntimeStatusInfo> {
    static RESTART_LOCK: Mutex<()> = Mutex::new(());
    let _guard = RESTART_LOCK.lock().unwrap();

    let _ = shutdown_local_runtime_in(state)?;
    let mut client = spawn_local_runtime(state)?;
    client.runtime_status()
}

fn shutdown_local_runtime_in(state: &Path) -> Result<bool> {
    let Some(mut client) = PushClient::prefer_current(state)? else {
        return Ok(false);
    };
    client.shutdown_runtime()?;
    drop(client);

    // Wait for the retiring runtime to exit and remove its endpoint file.
    let endpoint_path = state.join(lyrel_transport::PUSH_ENDPOINT);
    let deadline = Instant::now() + Duration::from_secs(3);
    while endpoint_path.exists() {
        if Instant::now() >= deadline {
            bail!("The old Runtime has not released its endpoint");
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(true)
}

fn spawn_local_runtime(state: &Path) -> Result<PushClient> {
    if let Ok(client) = PushClient::connect(state) {
        return Ok(client);
    }
    let (runtime, holder) = resolve_local_helpers(state)?;
    let mut command = ProcessCommand::new(runtime);
    command
        .arg(state)
        .arg(holder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .context("Starting the bundled terminal Runtime")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(client) = PushClient::connect(state) {
            thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(client);
        }
        if let Some(status) = child.try_wait()? {
            bail!("The bundled terminal Runtime exited: {status}");
        }
        if Instant::now() >= deadline {
            bail!("The bundled terminal Runtime did not publish its endpoint");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn resolve_local_helpers(state: &Path) -> Result<(PathBuf, PathBuf)> {
    let app = std::env::current_exe()?;
    let install = app
        .parent()
        .context("The application directory is unavailable")?;
    #[cfg(windows)]
    {
        let _ = lyrel_foundation::runtime_helpers::reclaim_retired_dirs(
            install,
            env!("CARGO_PKG_VERSION"),
        );
    }
    let names = ["lyrel-runtime", "lyrel-holder"]
        .map(|name| format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let (packaged, runtime, holder) = if let Some((runtime, holder)) =
        lyrel_foundation::runtime_helpers::resolve_helpers(install, Some(env!("CARGO_PKG_VERSION")))
    {
        (true, runtime, holder)
    } else {
        let [runtime, holder] = names.map(|name| install.join(name));
        (false, runtime, holder)
    };
    for binary in [&runtime, &holder] {
        anyhow::ensure!(
            binary.is_file(),
            "The bundled terminal helper is missing: {}",
            binary.display()
        );
    }
    #[cfg(windows)]
    if packaged {
        return stage_windows_helpers(state, install, [runtime, holder]);
    }
    #[cfg(not(windows))]
    let _ = (state, packaged);
    #[cfg(windows)]
    let _ = state;
    Ok((runtime, holder))
}

#[cfg(windows)]
fn stage_windows_helpers(
    state: &Path,
    install: &Path,
    binaries: [PathBuf; 2],
) -> Result<(PathBuf, PathBuf)> {
    use sha2::{Digest as _, Sha256};
    use std::fmt::Write as _;
    use std::io::Read as _;

    let cache = state.with_extension("helpers");
    std::fs::create_dir_all(&cache)?;
    let staged = tempfile::tempdir_in(&cache)?;
    let mut identity = Sha256::new();
    for source in &binaries {
        let destination = staged.path().join(source.file_name().unwrap());
        std::fs::copy(source, &destination)?;
        let mut file = std::fs::File::open(&destination)?;
        let mut buffer = [0; 32 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            identity.update(&buffer[..count]);
        }
    }
    let conpty = lyrel_conpty::runtime_directory(install);
    let destination = lyrel_conpty::runtime_directory(staged.path());
    std::fs::create_dir_all(&destination)?;
    for name in ["conpty.dll", "OpenConsole.exe", "LICENSE-ConPTY.txt"] {
        let bytes = std::fs::read(conpty.join(name))?;
        identity.update(&bytes);
        std::fs::write(destination.join(name), bytes)?;
    }
    let mut stamp = String::with_capacity(64);
    for byte in identity.finalize() {
        write!(&mut stamp, "{byte:02x}")?;
    }
    let target = cache.join(stamp);
    match std::fs::rename(staged.path(), &target) {
        Ok(()) => {}
        Err(_) if target.is_dir() => {}
        Err(error) => return Err(error).context("Staging the terminal Runtime and Holder"),
    }
    let [runtime, holder] = binaries.map(|path| target.join(path.file_name().unwrap()));
    Ok((runtime, holder))
}
