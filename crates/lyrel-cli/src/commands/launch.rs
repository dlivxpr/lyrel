use std::path::Path;

use anyhow::{Context as _, Result, bail};
use serde_json::json;

use super::{Outcome, report};
use crate::runtime_client;

pub(super) fn execute(
    path: Option<std::path::PathBuf>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    match path {
        Some(word) if !looks_like_a_path(&word) => bail!(
            "unknown subcommand '{}' — run `lyrel --help` for the list. \
             (A path in this position would open the GUI there, but \
             '{}' does not name one.)",
            word.display(),
            word.display(),
        ),
        path => launch_gui(path, runtime_dir, machine, config_dir),
    }
}

fn looks_like_a_path(path: &std::path::Path) -> bool {
    path.to_str().is_some_and(|s| {
        s.starts_with('/')
            || s.starts_with('.')
            || s.starts_with('~')
            || s.contains('/')
            || s.contains('\\')
    }) || path.exists()
}

fn launch_gui(
    path: Option<std::path::PathBuf>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    if let Some(machine) = machine {
        bail!(
            "`lyrel [PATH]` controls the GUI on this machine and cannot be combined with -m {machine}"
        );
    }

    let path = path.map(resolve_gui_path).transpose()?;
    let wire_path = path.as_deref().and_then(|p| p.to_str().map(str::to_owned));
    let request_path = path
        .is_none()
        .then_some(None)
        .or_else(|| wire_path.clone().map(Some));

    let delivered = match request_path {
        Some(p) => match runtime_client::maybe_connect(runtime_dir, None, config_dir)? {
            Some(mut client) => client.gui_open(p, None, None).unwrap_or(false),
            None => false,
        },
        None => false,
    };

    if !delivered {
        crate::gui::launch(path.as_deref())?;
    }
    report(
        "",
        json!({
            "path": wire_path,
            "delivered": delivered,
            "launched": !delivered,
        }),
    )
}

fn resolve_gui_path(raw: std::path::PathBuf) -> Result<std::path::PathBuf> {
    let expanded = raw.to_str().and_then(expand_home).unwrap_or(raw);
    let path = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .context("reading the current directory")?
            .join(expanded)
    };
    let metadata =
        std::fs::metadata(&path).with_context(|| format!("opening {}", path.display()))?;
    if !metadata.is_dir() {
        bail!("{} is not a directory", path.display());
    }
    Ok(path)
}

fn expand_home(raw: &str) -> Option<std::path::PathBuf> {
    let rest = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"));
    if raw != "~" && rest.is_none() {
        return None;
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)?;
    Some(match rest {
        Some(rest) => home.join(rest),
        None => home,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_words_are_rejected_as_unknown_subcommands() {
        assert!(!looks_like_a_path(Path::new("statu")));
        assert!(looks_like_a_path(Path::new("./project")));
        assert!(looks_like_a_path(Path::new("/tmp/project")));
        assert!(looks_like_a_path(Path::new("~/code")));
    }
}
