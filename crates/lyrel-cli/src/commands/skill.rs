use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use lyrel_foundation::core::agent_hooks::HookAgent;
use lyrel_foundation::core::lyrel_skill::{
    self, LyrelSkillStatus, LyrelSkillTarget, RemoveOptions, SetupOptions,
};
use lyrel_foundation::host::Host;
use serde_json::{Value, json};

use crate::cli::{
    SkillCmd, SkillRemoveArgs, SkillSetupArgs, SkillShowArgs, SkillStatusArgs, SkillTargetArgs,
};
use crate::commands::{Outcome, report};
use crate::next;

pub fn execute(
    cmd: SkillCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    match cmd {
        SkillCmd::Show(args) => show(args),
        SkillCmd::Status(args) => status(args, runtime_dir, machine, config_dir),
        SkillCmd::Setup(args) => setup(args, runtime_dir, machine, config_dir),
        SkillCmd::Remove(args) => remove(args, runtime_dir, machine, config_dir),
    }
}

fn resolve_target(target: &SkillTargetArgs, host: &dyn Host) -> Result<LyrelSkillTarget> {
    if let Some(agent) = target.agent {
        return Ok(LyrelSkillTarget::Agent(agent.into_hook_agent()));
    }
    if let Some(project) = &target.project {
        let resolved = if host.is_absolute(project) {
            project.clone()
        } else if host.id().is_local() {
            let cwd = std::env::current_dir().context("reading current working directory")?;
            let joined = if project.as_os_str() == "." {
                cwd
            } else {
                cwd.join(project)
            };
            joined
        } else {
            bail!(
                "relative --project path '{}' is not supported on a remote host; pass an absolute remote path",
                project.display()
            );
        };
        return Ok(LyrelSkillTarget::Project(PathBuf::from(resolved)));
    }
    Ok(LyrelSkillTarget::Shared)
}

fn show(args: SkillShowArgs) -> Result<Outcome> {
    let rel = args.file.as_deref().unwrap_or("SKILL.md");
    let Some(content) = lyrel_skill::embedded_file(rel) else {
        let available: Vec<&str> = lyrel_skill::embedded_files()
            .iter()
            .map(|f| f.path)
            .collect();
        bail!(
            "embedded skill file '{rel}' not found; available files: {}",
            available.join(", ")
        );
    };
    let files: Vec<&str> = lyrel_skill::embedded_files()
        .iter()
        .map(|f| f.path)
        .collect();
    report(
        content.to_string(),
        json!({
            "name": lyrel_skill::SKILL_NAME,
            "version": lyrel_skill::current_version(),
            "bundle_hash": lyrel_skill::bundle_hash(),
            "file": rel,
            "files": files,
            "content": content,
        }),
    )
}

fn status_json(st: &LyrelSkillStatus) -> Value {
    json!({
        "target": st.target.kind_slug(),
        "label": st.target.display_label(),
        "path": st.path.to_string_lossy(),
        "status": st.state.as_str(),
        "installed_version": st.installed_version,
        "current_version": st.current_version,
        "modified_files": st.modified_files,
        "extra_files": st.extra_files,
    })
}

fn format_status_line(st: &LyrelSkillStatus) -> String {
    let mut line = format!(
        "{:<14} {:<16} {}",
        st.target.kind_slug(),
        st.state.as_str(),
        st.path.display()
    );
    if !st.modified_files.is_empty() {
        line.push_str(&format!(" (modified: {})", st.modified_files.join(", ")));
    }
    if !st.extra_files.is_empty() {
        line.push_str(&format!(" (extra: {})", st.extra_files.join(", ")));
    }
    line
}

fn status(
    args: SkillStatusArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let host = next::host_for_machine(runtime_dir, machine, config_dir)?;
    if args.all {
        let mut targets = vec![LyrelSkillTarget::Shared];
        for agent in HookAgent::ALL {
            targets.push(LyrelSkillTarget::Agent(agent));
        }
        if args.target.project.is_some() {
            targets.push(resolve_target(&args.target, host.as_ref())?);
        }
        let mut statuses = Vec::with_capacity(targets.len());
        let mut lines = Vec::with_capacity(targets.len());
        for target in &targets {
            let st = lyrel_skill::status(host.as_ref(), None, target)
                .with_context(|| format!("inspecting skill status for {}", target.kind_slug()))?;
            lines.push(format_status_line(&st));
            statuses.push(status_json(&st));
        }
        return report(
            lines.join("\n"),
            json!({
                "entries": statuses,
            }),
        );
    }

    let target = resolve_target(&args.target, host.as_ref())?;
    let st = lyrel_skill::status(host.as_ref(), None, &target)
        .with_context(|| format!("inspecting skill status for {}", target.kind_slug()))?;
    report(format_status_line(&st), status_json(&st))
}

fn setup(
    args: SkillSetupArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let host = next::host_for_machine(runtime_dir, machine, config_dir)?;
    let target = resolve_target(&args.target, host.as_ref())?;
    let outcome = lyrel_skill::setup(
        host.as_ref(),
        None,
        &target,
        SetupOptions {
            dry_run: args.dry_run,
            force: args.force,
        },
    )
    .with_context(|| format!("setting up lyrel skill for {}", target.kind_slug()))?;

    let mut human = format!("{} {}", outcome.action.as_str(), outcome.path.display());
    if !outcome.preserved_files.is_empty() {
        human.push_str(&format!(
            " (preserved: {})",
            outcome.preserved_files.join(", ")
        ));
    }

    report(
        human,
        json!({
            "target": outcome.target.kind_slug(),
            "path": outcome.path.to_string_lossy(),
            "action": outcome.action.as_str(),
            "dry_run": args.dry_run,
            "files_written": outcome.files_written,
            "preserved_files": outcome.preserved_files,
        }),
    )
}

fn remove(
    args: SkillRemoveArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let host = next::host_for_machine(runtime_dir, machine, config_dir)?;
    let target = resolve_target(&args.target, host.as_ref())?;
    let outcome = lyrel_skill::remove(
        host.as_ref(),
        None,
        &target,
        RemoveOptions {
            dry_run: args.dry_run,
        },
    )
    .with_context(|| format!("removing lyrel skill for {}", target.kind_slug()))?;

    let mut human = format!("{} {}", outcome.action.as_str(), outcome.path.display());
    if !outcome.preserved_files.is_empty() {
        human.push_str(&format!(
            " (preserved: {})",
            outcome.preserved_files.join(", ")
        ));
    }

    report(
        human,
        json!({
            "target": outcome.target.kind_slug(),
            "path": outcome.path.to_string_lossy(),
            "action": outcome.action.as_str(),
            "dry_run": args.dry_run,
            "removed_files": outcome.removed_files,
            "preserved_files": outcome.preserved_files,
        }),
    )
}
