//! Implicit `<dir>` classification and `lyrel://open-project` wakeup handler.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;
use url::Url;

use crate::commands::normalize_verbatim_cwd;
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// All known top-level command names and aliases recognized by `lyrel`.
/// Used by the implicit `<dir>` classifier so real commands are never hijacked by a directory
/// with the same name.
pub const KNOWN_TOP_LEVEL_COMMANDS: &[&str] = &[
    "agent",
    "daemon",
    "workspace",
    "worktree",
    "project",
    "terminal",
    "script",
    "clone",
    "onboard",
    "hooks",
    "help",
    // Daemon shortcuts
    "start",
    "status",
    "restart",
    "reload",
    "pair",
    // Agent shortcuts
    "ls",
    "run",
    "import",
    "attach",
    "logs",
    "stop",
    "delete",
    "send",
    "inspect",
    "wait",
    "archive",
    // Admin, provider, connectivity, access, plugin, and speech subcommand groups
    "schedule",
    "heartbeat",
    "provider",
    "usage",
    "host",
    "hub",
    "access",
    "auth",
    "permit",
    "plugin",
    "speech",
];

/// Classifies whether `args` represents an implicit `<dir>` invocation (`lyrel <existing-dir>`).
///
/// Must run after [`crate::dispatch_fast_path`] and before `clap::Parser::try_parse_from`.
/// Returns `Some(raw_dir)` only when the first non-flag positional argument is NOT a known
/// subcommand/alias and points to an existing directory on disk (or explicitly looks like a path
/// containing traversal segments such as `../` that should be rejected by [`validate_open_project_dir`]).
pub fn classify_implicit_dir(args: &[String]) -> Option<String> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            let next = args.get(i + 1)?;
            return if Path::new(next).is_dir() {
                Some(next.clone())
            } else {
                None
            };
        }
        if arg == "--home" || arg == "--host" || arg == "-o" || arg == "--format" {
            i += 2;
            continue;
        }
        if arg.starts_with("--home=")
            || arg.starts_with("--host=")
            || arg.starts_with("--format=")
            || arg.starts_with("-o=")
            || arg == "--json"
            || arg == "-q"
            || arg == "--quiet"
            || arg == "--no-headers"
            || arg == "--no-color"
            || arg == "-v"
            || arg == "--version"
            || arg == "-h"
            || arg == "--help"
            || arg == "--relay"
            || arg == "--no-relay"
        {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return None;
        }
        if KNOWN_TOP_LEVEL_COMMANDS.contains(&arg) {
            return None;
        }
        let path = Path::new(arg);
        if path.is_dir() {
            return Some(arg.to_owned());
        }
        return None;
    }
    None
}

/// Validates and canonicalizes an `open-project` directory argument.
///
/// Rejects control characters, empty strings, `..` parent traversal segments, and non-directories.
pub fn validate_open_project_dir(raw: &str) -> Result<PathBuf, CliError> {
    if raw.is_empty() || raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CliError::usage(
            "INVALID_DIRECTORY",
            "directory path must be non-empty and contain no control characters",
        ));
    }
    let path = Path::new(raw);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(CliError::usage(
            "INVALID_DIRECTORY",
            "directory path must not contain '..' traversal segments",
        ));
    }
    if !path.is_dir() {
        return Err(CliError::not_found(
            "DIRECTORY_NOT_FOUND",
            format!("directory '{}' does not exist", raw),
        ));
    }
    std::fs::canonicalize(path).map_err(|err| {
        CliError::usage(
            "INVALID_DIRECTORY",
            format!("failed resolving directory '{raw}': {err}"),
        )
    })
}

/// Dispatches a validated `open-project` wake-up request through a testable seam.
///
/// Never executes a shell or arbitrary binary from the directory path. Respects
/// `LYREL_OPEN_PROJECT_DRY_RUN=1|true` so automated tests verify canonicalization and URL routing
/// without launching a desktop GUI.
pub fn dispatch_open_project(raw_dir: &str, out: &OutputContext) -> Result<(), CliError> {
    let canonical = validate_open_project_dir(raw_dir)?;
    let dir_str = normalize_verbatim_cwd(&canonical.to_string_lossy());
    let mut url = Url::parse("lyrel://open-project")
        .map_err(|err| CliError::runtime("URI_ERROR", err.to_string()))?;
    url.query_pairs_mut().append_pair("dir", &dir_str);
    let url_str = url.to_string();

    let dry_run = std::env::var("LYREL_OPEN_PROJECT_DRY_RUN")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);

    let launched = if dry_run {
        false
    } else {
        open_lyrel_protocol_uri(&url_str)
    };

    let payload = json!({
        "ok": true,
        "action": "open-project",
        "dir": dir_str,
        "url": url_str,
        "dryRun": dry_run,
        "launched": launched,
    });
    let human = if dry_run {
        format!("open-project (dry-run): {dir_str}")
    } else if launched {
        format!("Opened project in Lyrel: {dir_str}")
    } else {
        format!("open-project ready: {dir_str} ({url_str})")
    };
    out.emit_single(&payload, Some(&dir_str), &human);
    Ok(())
}

/// Attempts to invoke the platform URL handler strictly with `shell: false`.
fn open_lyrel_protocol_uri(uri: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(uri)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(uri)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(target_os = "windows")]
    {
        // Use rundll32 url.dll,FileProtocolHandler directly without cmd.exe.
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", uri])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = uri;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn implicit_dir_classifier_distinguishes_commands_from_directories() {
        let tmp = TempDir::new().unwrap();
        let dir_str = tmp.path().to_str().unwrap().to_owned();

        assert_eq!(
            classify_implicit_dir(std::slice::from_ref(&dir_str)),
            Some(dir_str.clone())
        );
        assert_eq!(
            classify_implicit_dir(&["--json".to_owned(), dir_str.clone()]),
            Some(dir_str.clone())
        );
        assert_eq!(
            classify_implicit_dir(&["--home".to_owned(), dir_str.clone(), "status".to_owned()]),
            None
        );
        // Known subcommand names must never be hijacked even if a directory exists.
        assert_eq!(classify_implicit_dir(&["agent".to_owned()]), None);
        assert_eq!(classify_implicit_dir(&["ls".to_owned()]), None);
        assert_eq!(classify_implicit_dir(&[]), None);
    }

    #[test]
    fn validate_open_project_dir_rejects_traversal_and_control_chars() {
        assert!(validate_open_project_dir("../escape").is_err());
        assert!(validate_open_project_dir("foo\0bar").is_err());
        assert!(validate_open_project_dir("foo\nbar").is_err());
        let tmp = TempDir::new().unwrap();
        let resolved = validate_open_project_dir(tmp.path().to_str().unwrap()).unwrap();
        assert!(resolved.is_dir());
    }
}
