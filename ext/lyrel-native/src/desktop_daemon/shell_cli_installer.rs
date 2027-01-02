//! User-level `~/.local/bin/lyrel` CLI trampoline/symlink installer and shell rc updater.

#![cfg(not(target_arch = "wasm32"))]

use crate::error::{CODE_DAEMON_MANAGER_ERROR, coded_error};

use super::CliInstallStatusDto;
use super::sidecar_locator::{SidecarPlatform, is_same_executable, native_asset_exe_candidates};

pub(super) fn user_home_dir() -> Result<std::path::PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                "unable to resolve user home directory",
                false,
            )
        })
}

pub(crate) fn cli_local_bin_dir(user_home: &std::path::Path) -> std::path::PathBuf {
    user_home.join(".local").join("bin")
}

pub(crate) fn cli_target_path(user_home: &std::path::Path) -> std::path::PathBuf {
    let filename = if cfg!(windows) { "lyrel.cmd" } else { "lyrel" };
    cli_local_bin_dir(user_home).join(filename)
}

pub(super) fn resolve_cli_source_executable_path() -> Option<std::path::PathBuf> {
    let cur_exe = std::env::current_exe().ok();
    resolve_cli_source_executable_for_platform(SidecarPlatform::current(), cur_exe.as_deref())
}

fn resolve_cli_source_executable_for_platform(
    platform: SidecarPlatform,
    current_exe: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let cli_bin = platform.binary_name();
    let not_self = |p: &std::path::Path| current_exe.is_none_or(|cur| !is_same_executable(p, cur));

    for env_key in ["LYREL_CLI_EXE", "LYREL_SIDECAR_EXE"] {
        if let Ok(raw) = std::env::var(env_key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = std::path::PathBuf::from(trimmed);
                if p.is_file() && not_self(&p) {
                    return Some(p);
                }
            }
        }
    }

    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some(cur_exe) = current_exe
        && let Some(parent) = cur_exe.parent()
    {
        for candidate in native_asset_exe_candidates(platform, parent, cli_bin) {
            if candidate.is_file() && not_self(&candidate) {
                return Some(candidate);
            }
        }
        for candidate in [
            parent.join("sidecar").join(cli_bin),
            parent.join("bin").join(cli_bin),
            parent.join(cli_bin),
        ] {
            if candidate.is_file() && not_self(&candidate) {
                return Some(candidate);
            }
        }
        if matches!(platform, SidecarPlatform::MacOs)
            && let Some(contents) = parent.parent()
        {
            let c = contents.join("Resources").join(cli_bin);
            if c.is_file() && not_self(&c) {
                return Some(c);
            }
        }
        let mut cursor = Some(parent);
        for _ in 0..6 {
            if let Some(dir) = cursor {
                roots.push(dir.to_path_buf());
                cursor = dir.parent();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    for root in roots {
        for candidate in [
            root.join("target").join("debug").join(cli_bin),
            root.join("target").join("release").join(cli_bin),
        ] {
            if candidate.is_file() && not_self(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn build_windows_cmd_trampoline(source: &std::path::Path) -> String {
    let s = source.to_string_lossy();
    [
        "@echo off".to_owned(),
        format!("set \"BUNDLED_CLI={s}\""),
        "if not exist \"%BUNDLED_CLI%\" (".to_owned(),
        "  echo Lyrel CLI not found at %BUNDLED_CLI% — is Lyrel installed? 1>&2".to_owned(),
        "  exit /b 1".to_owned(),
        ")".to_owned(),
        "call \"%BUNDLED_CLI%\" %*".to_owned(),
        "exit /b %errorlevel%".to_owned(),
    ]
    .join("\r\n")
}

fn path_or_symlink_exists(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn is_own_cli_install(target: &std::path::Path, source: Option<&std::path::Path>) -> bool {
    let Some(src) = source else {
        return false;
    };
    #[cfg(windows)]
    {
        std::fs::read_to_string(target)
            .map(|c| c == build_windows_cmd_trampoline(src))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::fs::read_link(target)
            .map(|linked| linked == src)
            .unwrap_or(false)
    }
}

pub(crate) fn get_cli_install_status_in_home(
    user_home: &std::path::Path,
    source: Option<&std::path::Path>,
) -> CliInstallStatusDto {
    let target = cli_target_path(user_home);
    let installed = path_or_symlink_exists(&target);
    let owned_by_app = installed && is_own_cli_install(&target, source);
    CliInstallStatusDto {
        installed,
        owned_by_app,
        available: source.is_some(),
        target_path: target.to_string_lossy().into_owned(),
        source_path: source.map(|p| p.to_string_lossy().into_owned()),
        shell_updated: false,
    }
}

fn ensure_local_bin_in_shell_rc(
    user_home: &std::path::Path,
    shell_env: Option<&str>,
    path_env: Option<&str>,
) -> bool {
    if cfg!(windows) {
        return false;
    }
    let local_bin = cli_local_bin_dir(user_home);
    let local_bin_str = local_bin.to_string_lossy();
    if let Some(pv) = path_env
        && pv
            .split(':')
            .any(|seg| seg == local_bin_str.as_ref() || seg == "~/.local/bin")
    {
        return false;
    }
    let Some(shell) = shell_env.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let shell_name = std::path::Path::new(shell)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let (rc_file, export_line) = match shell_name {
        "zsh" => (
            user_home.join(".zshrc"),
            "export PATH=\"$HOME/.local/bin:$PATH\"",
        ),
        "bash" => (
            if cfg!(target_os = "macos") {
                user_home.join(".bash_profile")
            } else {
                user_home.join(".bashrc")
            },
            "export PATH=\"$HOME/.local/bin:$PATH\"",
        ),
        "fish" => (
            user_home.join(".config").join("fish").join("config.fish"),
            "fish_add_path $HOME/.local/bin",
        ),
        _ => return false,
    };
    if let Ok(existing) = std::fs::read_to_string(&rc_file)
        && existing.contains(".local/bin")
    {
        return false;
    }
    if let Some(parent) = rc_file.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    use std::io::Write as _;
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&rc_file)
    else {
        return false;
    };
    let snippet = format!("\n# Added by Lyrel\n{export_line}\n");
    file.write_all(snippet.as_bytes()).is_ok()
}

pub(crate) fn install_cli_in_home(
    user_home: &std::path::Path,
    source: &std::path::Path,
    shell_env: Option<&str>,
    path_env: Option<&str>,
) -> Result<CliInstallStatusDto, String> {
    let bin_dir = cli_local_bin_dir(user_home);
    std::fs::create_dir_all(&bin_dir).map_err(|err| {
        coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            format!("failed to create {}: {err}", bin_dir.display()),
            false,
        )
    })?;
    let target = cli_target_path(user_home);
    if path_or_symlink_exists(&target) {
        std::fs::remove_file(&target).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to replace {}: {err}", target.display()),
                false,
            )
        })?;
    }
    #[cfg(windows)]
    {
        let content = build_windows_cmd_trampoline(source);
        std::fs::write(&target, content).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to write {}: {err}", target.display()),
                false,
            )
        })?;
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(source, &target).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to symlink {}: {err}", target.display()),
                false,
            )
        })?;
    }
    let shell_updated = ensure_local_bin_in_shell_rc(user_home, shell_env, path_env);
    let mut status = get_cli_install_status_in_home(user_home, Some(source));
    status.shell_updated = shell_updated;
    Ok(status)
}

pub(crate) fn uninstall_cli_in_home(
    user_home: &std::path::Path,
    source: Option<&std::path::Path>,
) -> Result<CliInstallStatusDto, String> {
    let target = cli_target_path(user_home);
    if is_own_cli_install(&target, source) {
        std::fs::remove_file(&target).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to remove {}: {err}", target.display()),
                false,
            )
        })?;
    }
    Ok(get_cli_install_status_in_home(user_home, source))
}
