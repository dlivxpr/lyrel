//! Heuristic commit message synthesis from staged changes and project metadata settings.

use std::collections::BTreeSet;
use std::path::Path;

use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, run_git_checked};
use crate::project_config::read_project_config;

use super::CheckoutOpError;

/// Synthesizes a commit message from staged changes, honoring `metadataGeneration.commitMessage`
/// from `lyrel.json` / `paseo.json` when configured.
pub fn generate_commit_message_for_repo(
    repo_root: &Path,
) -> Result<(String, Option<String>), CheckoutOpError> {
    let instructions = read_project_config(repo_root)
        .ok()
        .and_then(|loaded| loaded.normalized)
        .and_then(|n| n.metadata_generation)
        .and_then(|m| m.commit_message)
        .and_then(|entry| entry.instructions)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let out = run_git_checked(
        ["diff", "--cached", "--name-status", "-z"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut deleted = Vec::new();
    let mut renamed = Vec::new();

    let mut parts = out.stdout.split(|b| *b == 0);
    while let Some(code_raw) = parts.next() {
        if code_raw.is_empty() {
            continue;
        }
        let code = String::from_utf8_lossy(code_raw);
        let first_path = parts
            .next()
            .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
            .unwrap_or_default();
        if code.starts_with('R') {
            let new_path = parts
                .next()
                .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
                .unwrap_or(first_path);
            renamed.push(new_path);
        } else if code.starts_with('A') {
            added.push(first_path);
        } else if code.starts_with('D') {
            deleted.push(first_path);
        } else if !first_path.is_empty() {
            modified.push(first_path);
        }
    }

    let total = added.len() + modified.len() + deleted.len() + renamed.len();
    if total == 0 {
        return Err(CheckoutOpError::new(
            "nothing_to_commit",
            "no staged changes available for commit message generation",
        ));
    }

    let use_conventional = instructions.as_deref().is_some_and(|ins| {
        let lower = ins.to_ascii_lowercase();
        lower.contains("conventional")
            || lower.contains("feat:")
            || lower.contains("chore:")
            || lower.contains("fix:")
    });

    let prefix = if use_conventional {
        let lower_ins = instructions.as_deref().unwrap_or("").to_ascii_lowercase();
        if lower_ins.contains("fix") {
            "fix"
        } else if !added.is_empty() && modified.is_empty() && deleted.is_empty() {
            "feat"
        } else if !deleted.is_empty() && added.is_empty() && modified.is_empty() {
            "refactor"
        } else {
            "chore"
        }
    } else if !added.is_empty() && modified.is_empty() && deleted.is_empty() {
        "feat"
    } else {
        "chore"
    };

    let scope_hint = extract_commit_scope(&added, &modified, &deleted, &renamed);
    let summary = if total == 1 {
        let (verb, path) = if let Some(p) = added.first() {
            ("add", p.as_str())
        } else if let Some(p) = deleted.first() {
            ("remove", p.as_str())
        } else if let Some(p) = renamed.first() {
            ("rename", p.as_str())
        } else {
            ("update", modified[0].as_str())
        };
        let file_name = path.rsplit('/').next().unwrap_or(path);
        format!("{verb} {file_name}")
    } else {
        let mut fragments = Vec::new();
        if !added.is_empty() {
            fragments.push(format!("add {}", added.len()));
        }
        if !modified.is_empty() {
            fragments.push(format!("update {}", modified.len()));
        }
        if !deleted.is_empty() {
            fragments.push(format!("remove {}", deleted.len()));
        }
        if !renamed.is_empty() {
            fragments.push(format!("rename {}", renamed.len()));
        }
        format!("{} files ({})", total, fragments.join(", "))
    };

    let message = match scope_hint {
        Some(scope) => format!("{prefix}({scope}): {summary}"),
        None => format!("{prefix}: {summary}"),
    };
    Ok((message, instructions))
}

fn extract_commit_scope(
    added: &[String],
    modified: &[String],
    deleted: &[String],
    renamed: &[String],
) -> Option<String> {
    let mut dirs = BTreeSet::new();
    for p in added
        .iter()
        .chain(modified.iter())
        .chain(deleted.iter())
        .chain(renamed.iter())
    {
        if let Some((first, _)) = p.split_once('/') {
            let clean = first.trim();
            if !clean.is_empty() && clean.len() <= 24 {
                dirs.insert(clean.to_owned());
            }
        } else {
            return None;
        }
    }
    if dirs.len() == 1 {
        dirs.into_iter().next()
    } else {
        None
    }
}
