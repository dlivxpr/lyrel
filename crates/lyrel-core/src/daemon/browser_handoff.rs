//! Remote browser hand-off entry point and `$BROWSER` fallback wrapper (#573).
//!
//! When a terminal pane runs without an existing `$BROWSER` setting, shell
//! integration exports `BROWSER` pointing at a single-path executable wrapper
//! created in `<config_dir>/bin/lyrel-browser` (or `.cmd` on Windows). That
//! wrapper invokes `<lyrel-server|lyrel-app> browser-open <url>`, which asks
//! the pane's owning daemon to deliver `ControlEvent::BrowserOpen` to the
//! desktop GUI attached to the pane's workspace.

use std::path::{Path, PathBuf};

use crate::daemon::control::{BrowserOpenOutcome, ControlHello, ControlRequest, ReplyOk, feature};

pub const LYREL_BROWSER_HELPER_ENV: &str = "LYREL_BROWSER_HELPER";

/// Exit code when multiple attached desktop clients make the target ambiguous.
pub const EXIT_AMBIGUOUS: i32 = 2;

#[cfg(unix)]
const HELPER_NAME: &str = "lyrel-browser";
#[cfg(windows)]
const HELPER_NAME: &str = "lyrel-browser.cmd";

#[cfg(unix)]
const HELPER_BODY: &str =
    "#!/bin/sh\nexec \"${LYREL_AGENT_HOOK_EXE:-lyrel-server}\" browser-open \"$@\"\n";

#[cfg(windows)]
const HELPER_BODY: &str = "@echo off\r\n\"%LYREL_AGENT_HOOK_EXE%\" browser-open %*\r\n";

/// Ensures the `$BROWSER` fallback helper script exists under `<config_dir>/bin/`
/// and returns its path. Returns `None` if the config directory is unavailable
/// or cannot be written.
pub fn ensure_browser_helper() -> Option<PathBuf> {
    let dir = crate::core::config::config_dir_path()?;
    ensure_browser_helper_in(&dir)
}

/// Ensures the `$BROWSER` fallback helper script exists under `config_dir/bin/`.
pub fn ensure_browser_helper_in(config_dir: &Path) -> Option<PathBuf> {
    let bin_dir = config_dir.join("bin");
    std::fs::create_dir_all(&bin_dir).ok()?;
    let path = bin_dir.join(HELPER_NAME);
    let needs_write = match std::fs::read_to_string(&path) {
        Ok(existing) => existing != HELPER_BODY,
        Err(_) => true,
    };
    if needs_write {
        std::fs::write(&path, HELPER_BODY).ok()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
    }
    Some(path)
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedArgs {
    url: String,
    pane: Option<u64>,
    client: Option<String>,
    json: bool,
}

fn parse_args(args: &[String]) -> Result<ParsedArgs, String> {
    let mut url: Option<String> = None;
    let mut pane: Option<u64> = None;
    let mut client: Option<String> = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--client" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "--client requires a value".to_string())?;
                client = Some(value.clone());
            }
            "--pane" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "--pane requires a value".to_string())?;
                pane = Some(parse_pane_id(value)?);
            }
            arg if arg.starts_with("--client=") => {
                client = Some(arg["--client=".len()..].to_string());
            }
            arg if arg.starts_with("--pane=") => {
                pane = Some(parse_pane_id(&arg["--pane=".len()..])?);
            }
            "--" => {
                if let Some(rest) = args.get(i + 1)
                    && url.is_none()
                {
                    url = Some(rest.clone());
                }
                break;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("unknown flag: {arg}"));
            }
            other => {
                if url.is_none() {
                    url = Some(other.to_string());
                }
            }
        }
        i += 1;
    }

    let raw_url =
        url.ok_or_else(|| "usage: browser-open <http(s)://url> [--client <name>]".to_string())?;
    let normalized = normalize_browser_url(&raw_url)?;
    Ok(ParsedArgs {
        url: normalized,
        pane,
        client,
        json,
    })
}

fn parse_pane_id(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim().strip_prefix('%').unwrap_or(raw.trim());
    trimmed
        .parse::<u64>()
        .map_err(|_| format!("invalid pane id '{raw}'"))
}

fn normalize_browser_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(loopback) = lyrel_protocol::core::web::parse_loopback_url(trimmed) {
        return Ok(loopback.normalized());
    }
    if lyrel_protocol::core::web::is_preview_address(trimmed) {
        return Ok(trimmed.to_string());
    }
    Err(format!(
        "unsupported URL '{trimmed}' — browser hand-off requires an http(s):// URL"
    ))
}

/// Entry point for `<lyrel-server|lyrel-app> browser-open <url> [--client <name>]`.
/// Returns the process exit code (`0` delivered, `2` ambiguous client, `1` error/no client).
pub fn run_browser_open(args: &[String]) -> i32 {
    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("lyrel browser-open: {e}");
            return 1;
        }
    };

    let pane = match parsed.pane.or_else(|| {
        std::env::var(lyrel_protocol::daemon::LYREL_PANE_ENV)
            .ok()
            .and_then(|v| parse_pane_id(&v).ok())
    }) {
        Some(id) => id,
        None => {
            eprintln!(
                "lyrel browser-open: LYREL_PANE is not set — run inside a lyrel terminal or pass --pane %N"
            );
            return 1;
        }
    };

    let hello = ControlHello::host_rpc(format!("lyrel-browser-{}", std::process::id()), hostname());
    let client = match lyrel_protocol::client::ControlClient::connect(&hello) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("lyrel browser-open: could not reach lyrel server: {e}");
            return 1;
        }
    };

    if !client.hello().has_feature(feature::BROWSER_HANDOFF) {
        eprintln!(
            "lyrel browser-open: this lyrel server does not support remote browser hand-off yet — update the server and retry"
        );
        client.close();
        return 1;
    }

    let reply = client.request(ControlRequest::BrowserOpen {
        pane,
        url: parsed.url.clone(),
        client: parsed.client.clone(),
    });
    client.close();

    match reply {
        Ok(ReplyOk::BrowserOpen(BrowserOpenOutcome::Delivered { client })) => {
            if parsed.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "pane": pane,
                        "url": parsed.url,
                        "opened": true,
                        "client": {
                            "token": client.token,
                            "hostname": client.hostname,
                        }
                    })
                );
            }
            0
        }
        Ok(ReplyOk::BrowserOpen(BrowserOpenOutcome::Ambiguous { clients })) => {
            if parsed.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "pane": pane,
                        "url": parsed.url,
                        "opened": false,
                        "ambiguous": true,
                        "reason": "multiple_clients",
                        "clients": clients,
                    })
                );
            } else {
                eprintln!("Multiple desktop clients are attached — choose one with --client:");
                for c in &clients {
                    eprintln!("  {} ({})", c.hostname, c.token);
                }
                eprintln!(
                    "Re-run: lyrel forward open {} --client <client>",
                    parsed.url
                );
            }
            EXIT_AMBIGUOUS
        }
        Ok(ReplyOk::BrowserOpen(BrowserOpenOutcome::NoClient)) => {
            if parsed.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "pane": pane,
                        "url": parsed.url,
                        "opened": false,
                        "reason": "no_client",
                    })
                );
            } else {
                eprintln!(
                    "lyrel browser-open: no attached desktop client available — open manually: {}",
                    parsed.url
                );
            }
            1
        }
        Ok(other) => {
            eprintln!("lyrel browser-open: unexpected server reply: {other:?}");
            1
        }
        Err(e) => {
            eprintln!("lyrel browser-open: {e}");
            1
        }
    }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_browser_helper_writes_idempotent_executable_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let path = ensure_browser_helper_in(dir.path()).unwrap();
        assert!(path.exists());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), HELPER_BODY);
        // Second call is idempotent.
        assert_eq!(ensure_browser_helper_in(dir.path()).unwrap(), path);
    }

    #[test]
    fn parse_args_accepts_http_https_and_bare_loopback_and_rejects_other_schemes() {
        let parsed = parse_args(&[
            "https://auth.example.com/oauth?redirect_uri=http%3A%2F%2Flocalhost%3A8400%2Fcb".into(),
            "--client".into(),
            "macbook".into(),
            "--pane".into(),
            "%5".into(),
        ])
        .unwrap();
        assert_eq!(parsed.pane, Some(5));
        assert_eq!(parsed.client.as_deref(), Some("macbook"));

        let loopback = parse_args(&["localhost:3000/app".into()]).unwrap();
        assert_eq!(loopback.url, "http://localhost:3000/app");

        assert!(parse_args(&["file:///etc/passwd".into()]).is_err());
        assert!(parse_args(&["javascript:alert(1)".into()]).is_err());
        assert!(parse_args(&[]).is_err());
    }
}
