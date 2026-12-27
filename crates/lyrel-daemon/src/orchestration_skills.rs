//! Atomic directory reconciliation transaction for built-in orchestration skills
//! (`handoff`, `advisor`, `committee`, and `lyrel-help`).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{ensure_private_dir, write_json_atomic};

const MANIFEST_FILE_NAME: &str = ".lyrel-skills-manifest.json";

/// Built-in Lyrel orchestration and help skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuiltinSkill {
    Handoff,
    Advisor,
    Committee,
    LyrelHelp,
}

impl BuiltinSkill {
    /// Directory name installed under the target skills root.
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Handoff => "handoff",
            Self::Advisor => "advisor",
            Self::Committee => "committee",
            Self::LyrelHelp => "lyrel-help",
        }
    }

    /// All bundled built-in skills in canonical order.
    pub const ALL: [Self; 4] = [
        Self::Handoff,
        Self::Advisor,
        Self::Committee,
        Self::LyrelHelp,
    ];

    /// Renders the `SKILL.md` markdown content for this built-in skill.
    pub const fn skill_markdown(self) -> &'static str {
        match self {
            Self::Handoff => {
                "---\nname: handoff\ndescription: Hand off the current task context cleanly to another Agent session.\n---\n\n# Handoff\n\nSummarize verified state, open risks, and next actions before delegating via `orchestration_spawn_agent`.\n"
            }
            Self::Advisor => {
                "---\nname: advisor\ndescription: Consult a focused advisor Agent session for an independent review or second opinion.\n---\n\n# Advisor\n\nFrame a crisp question with relevant file paths and constraints, then request a concise recommendation.\n"
            }
            Self::Committee => {
                "---\nname: committee\ndescription: Coordinate parallel specialist Agent sessions and synthesize their findings.\n---\n\n# Committee\n\nSplit the problem into independent review angles, run parallel sessions, and reconcile disagreements with evidence.\n"
            }
            Self::LyrelHelp => {
                "---\nname: lyrel-help\ndescription: Quick reference for Lyrel workspaces, orchestration tools, and safety rules.\n---\n\n# Lyrel Help\n\nUse Lyrel orchestration tools to manage workspaces, sessions, schedules, and change requests while respecting tool policies.\n"
            }
        }
    }

    /// Stable SHA-256 hash of this skill's payload.
    pub fn content_hash(self) -> String {
        let digest = Sha256::digest(self.skill_markdown().as_bytes());
        let mut hex = String::with_capacity(digest.len() * 2);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    }
}

/// Persisted ownership manifest tracking which skill directories are managed by Lyrel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillsManifest {
    managed_skills: BTreeSet<String>,
}

/// Summary returned after an atomic reconciliation transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillReconcileReport {
    pub installed: Vec<String>,
    pub updated: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: Vec<String>,
}

/// Errors returned by [`OrchestrationSkillsManager::reconcile`].
#[derive(Debug, Error)]
pub enum SkillReconcileError {
    #[error("Skill reconciliation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Skill manifest write failed: {0}")]
    Atomic(#[from] crate::atomic_fs::AtomicFsError),
    #[error("Refusing to reconcile symlink path: {0}")]
    SymlinkRejected(String),
    #[error("Skill target directory parent is unavailable: {0}")]
    InvalidTarget(String),
    #[error("Transaction failed and was rolled back: {0}")]
    RolledBack(String),
}

impl SkillReconcileError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::SymlinkRejected(_) => "skill_symlink_rejected",
            Self::InvalidTarget(_) => "skill_invalid_target",
            Self::RolledBack(_) => "skill_reconcile_rolled_back",
            Self::Io(_) | Self::Atomic(_) => "skill_reconcile_io_error",
        }
    }
}

/// Manages installation and uninstallation of built-in orchestration skills using an
/// atomic staging + backup/rollback directory reconciliation transaction.
pub struct OrchestrationSkillsManager;

impl OrchestrationSkillsManager {
    /// Atomically reconciles `target_dir` so its managed built-in skills match `desired`.
    ///
    /// - Leaves unmanaged user-created directories untouched.
    /// - Rejects symlink targets and symlinked skill entries.
    /// - Stages all new/updated files in a sibling temp directory before swapping.
    /// - Rolls back backups if any swap step fails, preventing partial writes.
    pub fn reconcile(
        target_dir: &Path,
        desired: &[BuiltinSkill],
    ) -> Result<SkillReconcileReport, SkillReconcileError> {
        ensure_private_dir(target_dir)?;
        reject_symlink(target_dir)?;

        let manifest_path = target_dir.join(MANIFEST_FILE_NAME);
        if manifest_path.exists() {
            reject_symlink(&manifest_path)?;
        }
        let prev_manifest = read_manifest(&manifest_path);

        let desired_set: BTreeSet<BuiltinSkill> = desired.iter().copied().collect();
        let desired_names: BTreeSet<String> = desired_set
            .iter()
            .map(|s| s.dir_name().to_owned())
            .collect();

        let to_remove: Vec<String> = prev_manifest
            .managed_skills
            .difference(&desired_names)
            .cloned()
            .collect();

        let mut to_install = Vec::new();
        let mut to_update = Vec::new();
        let mut unchanged = Vec::new();

        for skill in &desired_set {
            let name = skill.dir_name();
            let dest = target_dir.join(name);
            if dest.exists() || dest.symlink_metadata().is_ok() {
                reject_symlink(&dest)?;
                let existing_md = fs::read_to_string(dest.join("SKILL.md")).ok();
                if existing_md.as_deref() == Some(skill.skill_markdown()) {
                    unchanged.push(name.to_owned());
                } else {
                    to_update.push(*skill);
                }
            } else {
                to_install.push(*skill);
            }
        }

        // Validate removal targets aren't symlinks.
        for name in &to_remove {
            let path = target_dir.join(name);
            if path.symlink_metadata().is_ok() {
                reject_symlink(&path)?;
            }
        }

        let tx_id = Uuid::new_v4().simple().to_string();
        let staging_dir = target_dir.join(format!(".lyrel-skills-stage-{tx_id}"));
        let backup_dir = target_dir.join(format!(".lyrel-skills-backup-{tx_id}"));

        // Phase 1: Stage all new/updated skill directories completely and fsync files.
        let mut staged_skills = Vec::with_capacity(to_install.len() + to_update.len());
        if !to_install.is_empty() || !to_update.is_empty() {
            fs::create_dir(&staging_dir)?;
            let stage_res = (|| -> Result<(), SkillReconcileError> {
                for skill in to_install.iter().chain(to_update.iter()) {
                    let sdir = staging_dir.join(skill.dir_name());
                    fs::create_dir(&sdir)?;
                    let md_path = sdir.join("SKILL.md");
                    let mut file = File::create(&md_path)?;
                    file.write_all(skill.skill_markdown().as_bytes())?;
                    file.sync_all()?;
                    drop(file);
                    staged_skills.push(skill.dir_name().to_owned());
                }
                Ok(())
            })();
            if let Err(err) = stage_res {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
        }

        // Phase 2: Move overwritten/removed existing managed dirs into backup dir.
        let mut backed_up: Vec<String> = Vec::new();
        let mut placed: Vec<String> = Vec::new();
        let needs_backup = !to_update.is_empty() || !to_remove.is_empty();
        if needs_backup && let Err(err) = fs::create_dir(&backup_dir) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err.into());
        }

        let commit_res = (|| -> Result<(), std::io::Error> {
            for name in to_update
                .iter()
                .map(|s| s.dir_name())
                .chain(to_remove.iter().map(String::as_str))
            {
                let src = target_dir.join(name);
                if src.exists() {
                    let dst = backup_dir.join(name);
                    fs::rename(&src, &dst)?;
                    backed_up.push(name.to_owned());
                }
            }

            // Phase 3: Atomically swap staged skill dirs into place.
            for name in &staged_skills {
                let staged = staging_dir.join(name);
                let final_path = target_dir.join(name);
                fs::rename(&staged, &final_path)?;
                placed.push(name.clone());
            }

            // Phase 4: Atomically persist updated manifest.
            let next_manifest = SkillsManifest {
                managed_skills: desired_names.clone(),
            };
            write_json_atomic(&manifest_path, &next_manifest)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            Ok(())
        })();

        if let Err(err) = commit_res {
            // Roll back in reverse order: remove placed dirs, restore backed-up dirs.
            for name in placed.iter().rev() {
                let _ = fs::remove_dir_all(target_dir.join(name));
            }
            for name in backed_up.iter().rev() {
                let _ = fs::rename(backup_dir.join(name), target_dir.join(name));
            }
            let _ = fs::remove_dir_all(&staging_dir);
            let _ = fs::remove_dir_all(&backup_dir);
            return Err(SkillReconcileError::RolledBack(err.to_string()));
        }

        let _ = fs::remove_dir_all(&staging_dir);
        let _ = fs::remove_dir_all(&backup_dir);

        Ok(SkillReconcileReport {
            installed: to_install.iter().map(|s| s.dir_name().to_owned()).collect(),
            updated: to_update.iter().map(|s| s.dir_name().to_owned()).collect(),
            removed: to_remove,
            unchanged,
        })
    }

    /// Uninstalls all Lyrel-managed built-in skills while preserving unmanaged user skills.
    pub fn uninstall_all(target_dir: &Path) -> Result<SkillReconcileReport, SkillReconcileError> {
        Self::reconcile(target_dir, &[])
    }
}

fn read_manifest(path: &Path) -> SkillsManifest {
    let Ok(bytes) = fs::read(path) else {
        return SkillsManifest::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn reject_symlink(path: &Path) -> Result<(), SkillReconcileError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(SkillReconcileError::SymlinkRejected(
            path.display().to_string(),
        ));
    }
    Ok(())
}

/// Helper to return a skill directory path under a root directory.
pub fn skill_dir_path(root: &Path, skill: BuiltinSkill) -> PathBuf {
    root.join(skill.dir_name())
}
