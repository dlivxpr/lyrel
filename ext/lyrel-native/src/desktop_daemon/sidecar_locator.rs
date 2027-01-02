//! Cross-platform sidecar binary resolution and version parity checks.

#![cfg(not(target_arch = "wasm32"))]

use super::SidecarResolutionDto;

const SIDECAR_VERSION_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SidecarPlatform {
    MacOs,
    Windows,
    Linux,
}

impl SidecarPlatform {
    pub(super) const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub(super) const fn binary_name(self) -> &'static str {
        match self {
            Self::Windows => "lyrel.exe",
            Self::MacOs | Self::Linux => "lyrel",
        }
    }

    const fn daemon_binary_name(self) -> &'static str {
        match self {
            Self::Windows => "lyrel-daemon.exe",
            Self::MacOs | Self::Linux => "lyrel-daemon",
        }
    }

    pub(super) const fn asset_subdir(self) -> &'static str {
        match self {
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }
}

fn native_asset_relative_dir(platform: SidecarPlatform) -> std::path::PathBuf {
    std::path::Path::new("nsh")
        .join("assets")
        .join("sidecar")
        .join(platform.asset_subdir())
}

pub(super) fn native_asset_exe_candidates(
    platform: SidecarPlatform,
    exe_parent: &std::path::Path,
    bin_name: &str,
) -> Vec<std::path::PathBuf> {
    let rel = native_asset_relative_dir(platform).join(bin_name);
    match platform {
        SidecarPlatform::MacOs => exe_parent
            .parent()
            .map(|contents| contents.join("Resources").join(rel))
            .into_iter()
            .collect(),
        SidecarPlatform::Windows | SidecarPlatform::Linux => vec![exe_parent.join(rel)],
    }
}

fn native_asset_bundle_candidates(
    platform: SidecarPlatform,
    bundle_dir: &std::path::Path,
    bin_name: &str,
) -> Vec<std::path::PathBuf> {
    let rel = native_asset_relative_dir(platform).join(bin_name);
    let mut out = Vec::new();
    if matches!(platform, SidecarPlatform::MacOs) {
        out.push(bundle_dir.join("Contents").join("Resources").join(&rel));
    }
    out.push(bundle_dir.join(rel));
    out
}

#[cfg(test)]
pub(crate) const fn sidecar_binary_name() -> &'static str {
    SidecarPlatform::current().binary_name()
}

fn normalize_compare_path(path: &std::path::Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = if cfg!(windows) {
        raw.strip_prefix(r"\\?\").unwrap_or(&raw)
    } else {
        &raw
    };
    if cfg!(windows) {
        stripped.to_ascii_lowercase()
    } else {
        stripped.to_owned()
    }
}

pub(super) fn is_same_executable(
    candidate: &std::path::Path,
    current_exe: &std::path::Path,
) -> bool {
    normalize_compare_path(candidate) == normalize_compare_path(current_exe)
}

pub(crate) fn resolve_local_daemon_executable_path() -> Option<std::path::PathBuf> {
    let cur_exe = std::env::current_exe().ok();
    resolve_local_daemon_executable_path_with_exe(cur_exe.as_deref())
}

pub(crate) fn resolve_local_daemon_executable_path_with_exe(
    current_exe: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    resolve_local_daemon_executable_path_for_platform(SidecarPlatform::current(), current_exe)
}

pub(super) fn resolve_local_daemon_executable_path_for_platform(
    platform: SidecarPlatform,
    current_exe: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let daemon_bin = platform.daemon_binary_name();
    let cli_bin = platform.binary_name();
    let not_self = |p: &std::path::Path| current_exe.is_none_or(|cur| !is_same_executable(p, cur));

    for env_key in ["LYREL_DAEMON_EXE", "LYREL_SIDECAR_EXE"] {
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
        // NSH 0.12.0 native per-platform `assets` destinations take highest bundled priority.
        for bin in [cli_bin, daemon_bin] {
            for candidate in native_asset_exe_candidates(platform, parent, bin) {
                if candidate.is_file() && not_self(&candidate) {
                    return Some(candidate);
                }
            }
        }
        // Legacy bundled and adjacent fallbacks (`sidecar/`, `bin/`, adjacent, macOS `Resources/`).
        for bin in [daemon_bin, cli_bin] {
            for candidate in [
                parent.join("sidecar").join(bin),
                parent.join("bin").join(bin),
                parent.join(bin),
            ] {
                if candidate.is_file() && not_self(&candidate) {
                    return Some(candidate);
                }
            }
        }
        if matches!(platform, SidecarPlatform::MacOs)
            && let Some(contents) = parent.parent()
        {
            for bin in [daemon_bin, cli_bin] {
                let c = contents.join("Resources").join(bin);
                if c.is_file() && not_self(&c) {
                    return Some(c);
                }
            }
        }
        // Walk up to 6 ancestors (covers `.nsh/build/...` dev runners back to workspace root).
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
        for sub in [
            root.join("target").join("debug").join(daemon_bin),
            root.join("target").join("release").join(daemon_bin),
            root.join("target").join("debug").join(cli_bin),
            root.join("target").join("release").join(cli_bin),
        ] {
            if sub.is_file() && not_self(&sub) {
                return Some(sub);
            }
        }
    }
    None
}

/// Extracts a normalized version string (e.g. `"0.1.0"`) from `lyrel --version` output.
pub(crate) fn parse_sidecar_version_output(raw: &str) -> Option<String> {
    for line in raw.lines() {
        for token in line.split_whitespace() {
            let trimmed = token.trim_matches(|c: char| {
                matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'')
            });
            let candidate = trimmed.strip_prefix('v').unwrap_or(trimmed);
            let valid_chars = candidate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
            if valid_chars
                && candidate.contains('.')
                && candidate.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

pub(super) fn normalize_version_str(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix('v').unwrap_or(trimmed)
}

fn probe_sidecar_version(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;

    let deadline = std::time::Instant::now() + SIDECAR_VERSION_PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }

    let mut stdout = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(v) = parse_sidecar_version_output(&stdout) {
        return Some(v);
    }
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    parse_sidecar_version_output(&stderr)
}

pub(crate) fn resolve_sidecar_binary(
    expected_version: &str,
    explicit_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
) -> SidecarResolutionDto {
    let cur_exe = std::env::current_exe().ok();
    resolve_sidecar_binary_with_exe(
        expected_version,
        explicit_path,
        bundle_dir_override,
        cur_exe.as_deref(),
    )
}

pub(crate) fn resolve_sidecar_binary_with_exe(
    expected_version: &str,
    explicit_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
    current_exe: Option<&std::path::Path>,
) -> SidecarResolutionDto {
    resolve_sidecar_binary_for_platform(
        SidecarPlatform::current(),
        expected_version,
        explicit_path,
        bundle_dir_override,
        current_exe,
    )
}

pub(super) fn resolve_sidecar_binary_for_platform(
    platform: SidecarPlatform,
    expected_version: &str,
    explicit_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
    current_exe: Option<&std::path::Path>,
) -> SidecarResolutionDto {
    let bin_name = platform.binary_name();
    let expected_norm = normalize_version_str(expected_version).to_owned();
    let not_self = |p: &std::path::Path| current_exe.is_none_or(|cur| !is_same_executable(p, cur));

    let mut candidates: Vec<(&'static str, std::path::PathBuf)> = Vec::new();
    if let Some(p) = explicit_path {
        candidates.push(("explicit", p.to_path_buf()));
    }
    if let Ok(env_path) = std::env::var("LYREL_SIDECAR_EXE") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            candidates.push(("env", std::path::PathBuf::from(trimmed)));
        }
    }
    if let Some(bundle_dir) = bundle_dir_override {
        for p in native_asset_bundle_candidates(platform, bundle_dir, bin_name) {
            candidates.push(("bundled", p));
        }
        candidates.push(("bundled", bundle_dir.join("sidecar").join(bin_name)));
        candidates.push(("bundled", bundle_dir.join("bin").join(bin_name)));
        candidates.push(("bundled", bundle_dir.join(bin_name)));
    } else if let Some(current) = current_exe
        && let Some(parent) = current.parent()
    {
        for p in native_asset_exe_candidates(platform, parent, bin_name) {
            candidates.push(("bundled", p));
        }
        candidates.push(("bundled", parent.join("sidecar").join(bin_name)));
        candidates.push(("bundled", parent.join("bin").join(bin_name)));
        candidates.push(("adjacent", parent.join(bin_name)));
        if matches!(platform, SidecarPlatform::MacOs)
            && let Some(contents_dir) = parent.parent()
        {
            candidates.push(("bundled", contents_dir.join("Resources").join(bin_name)));
        }
    }

    let found_entry = candidates
        .into_iter()
        .find(|(_, path)| path.is_file() && not_self(path));

    let Some((source, path)) = found_entry else {
        return SidecarResolutionDto {
            found: false,
            path: None,
            binary_name: bin_name.to_owned(),
            source: "none".to_owned(),
            reported_version: None,
            expected_version: expected_norm.clone(),
            version_matches: false,
            guidance: format!(
                "Bundled sidecar binary '{bin_name}' (version {expected_norm}) was not found. Reinstall the desktop package or set LYREL_SIDECAR_EXE to a matching '{bin_name}' binary."
            ),
        };
    };

    let reported_version = probe_sidecar_version(&path);
    let version_matches = reported_version
        .as_deref()
        .is_some_and(|v| normalize_version_str(v) == expected_norm);
    let path_str = path.to_string_lossy().into_owned();
    let guidance = match (reported_version.as_deref(), version_matches) {
        (Some(rep), true) => format!(
            "Bundled sidecar '{bin_name}' matches expected version {expected_norm} (reported {rep})."
        ),
        (Some(rep), false) => format!(
            "Sidecar version mismatch: found '{bin_name}' v{rep} at '{path_str}', expected v{expected_norm}. Replace the sidecar binary from the matching desktop release before starting or upgrading."
        ),
        (None, _) => format!(
            "Unable to verify version of '{bin_name}' at '{path_str}' (expected v{expected_norm}). Verify the binary is executable and supports '--version'."
        ),
    };

    SidecarResolutionDto {
        found: true,
        path: Some(path_str),
        binary_name: bin_name.to_owned(),
        source: source.to_owned(),
        reported_version,
        expected_version: expected_norm,
        version_matches,
        guidance,
    }
}
