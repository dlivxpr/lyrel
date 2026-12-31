//! Dedicated `agent.skills.*` RPC state & persistence backed by [`DaemonConfigStore`].
//!
//! Computes a Paseo-compatible `SkillsSnapshot` from the daemon's configured `availableSkills`
//! (merged with any skill directories under `$LYREL_HOME/skills`) and persisted `skillsSelection`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::daemon_config::{DaemonConfigError, DaemonConfigStore};
use crate::orchestration_skills::BuiltinSkill;

/// Selection mode persisted under `skillsSelection` in `lyrel.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum AgentSkillSelection {
    All,
    Custom { skills: Vec<String> },
}

impl Default for AgentSkillSelection {
    fn default() -> Self {
        Self::All
    }
}

/// One pending skill directory operation reported in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillOpDto {
    pub kind: String,
    pub name: String,
}

/// Paseo-compatible status snapshot returned by `agent.skills.get_status/reconcile/uninstall`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsSnapshotDto {
    pub state: String,
    pub ops: Vec<SkillOpDto>,
    pub available: Vec<String>,
    pub installed: Vec<String>,
    pub selection: AgentSkillSelection,
}

/// Removal confirmation challenge returned when deselecting skills without confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsConfirmationRequired {
    pub removals: Vec<String>,
}

/// Response payload returned by `agent.skills.save_selection.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsSaveResultDto {
    pub state: String,
    pub ops: Vec<SkillOpDto>,
    pub available: Vec<String>,
    pub installed: Vec<String>,
    pub selection: AgentSkillSelection,
    pub confirmation_required: Option<SkillsConfirmationRequired>,
}

/// Coerces an arbitrary JSON value into a normalized [`AgentSkillSelection`].
pub fn coerce_skill_selection(raw: Option<&Value>) -> AgentSkillSelection {
    let Some(obj) = raw.and_then(Value::as_object) else {
        return AgentSkillSelection::All;
    };
    match obj.get("mode").and_then(Value::as_str) {
        Some("custom") => {
            let mut set = BTreeSet::new();
            if let Some(arr) = obj.get("skills").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            set.insert(trimmed.to_owned());
                        }
                    }
                }
            }
            AgentSkillSelection::Custom {
                skills: set.into_iter().collect(),
            }
        }
        _ => AgentSkillSelection::All,
    }
}

/// Coerces a list of skill names into a sorted, deduplicated vector.
pub fn coerce_skill_names(raw: Option<&Value>) -> Vec<String> {
    let mut set = BTreeSet::new();
    if let Some(arr) = raw.and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    set.insert(trimmed.to_owned());
                }
            }
        }
    }
    set.into_iter().collect()
}

/// Discovers the sorted, deduplicated catalog of available skills from `lyrel.json`
/// (`availableSkills`), built-in orchestration skills, and `$LYREL_HOME/skills` subdirectories.
pub fn resolve_available_skills(config: &Value, lyrel_home: &Path) -> Vec<String> {
    let mut set = BTreeSet::new();
    if let Some(arr) = config.get("availableSkills").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    set.insert(trimmed.to_owned());
                }
            }
        }
    }
    let skills_dir = lyrel_home.join("skills");
    if let Ok(entries) = fs::read_dir(&skills_dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|ft| ft.is_dir())
                && let Some(name) = entry.file_name().to_str()
            {
                let trimmed = name.trim();
                if !trimmed.is_empty() && !trimmed.starts_with('.') {
                    set.insert(trimmed.to_owned());
                }
            }
        }
    }
    // Include built-in orchestration skills only when config hasn't explicitly supplied a custom
    // list and `$LYREL_HOME/skills` didn't enumerate anything, or leave empty if configured empty.
    if set.is_empty() && config.get("availableSkills").is_none() {
        for skill in BuiltinSkill::ALL {
            set.insert(skill.dir_name().to_owned());
        }
    }
    set.into_iter().collect()
}

fn compute_snapshot(config: &Value, lyrel_home: &Path) -> SkillsSnapshotDto {
    let available = resolve_available_skills(config, lyrel_home);
    let selection = coerce_skill_selection(config.get("skillsSelection"));
    let installed: Vec<String> = match &selection {
        AgentSkillSelection::All => available.clone(),
        AgentSkillSelection::Custom { skills } => {
            let chosen: BTreeSet<&str> = skills.iter().map(String::as_str).collect();
            available
                .iter()
                .filter(|name| chosen.contains(name.as_str()))
                .cloned()
                .collect()
        }
    };
    let state = match &selection {
        AgentSkillSelection::Custom { skills } if skills.is_empty() => "not-installed",
        _ if installed.is_empty() && !available.is_empty() => "not-installed",
        _ => "up-to-date",
    }
    .to_owned();

    SkillsSnapshotDto {
        state,
        ops: Vec::new(),
        available,
        installed,
        selection,
    }
}

/// Returns the current skills status snapshot without mutating persisted config.
pub fn get_status(config_store: &DaemonConfigStore, lyrel_home: &Path) -> SkillsSnapshotDto {
    let cfg = config_store.get();
    compute_snapshot(&cfg, lyrel_home)
}

/// Reconciles skills status snapshot (returns the current converged snapshot).
pub fn reconcile(config_store: &DaemonConfigStore, lyrel_home: &Path) -> SkillsSnapshotDto {
    get_status(config_store, lyrel_home)
}

/// Uninstalls managed skills by persisting `{ "mode": "custom", "skills": [] }`.
pub fn uninstall(
    config_store: &DaemonConfigStore,
    lyrel_home: &Path,
) -> Result<SkillsSnapshotDto, DaemonConfigError> {
    let patch = json!({
        "skillsSelection": { "mode": "custom", "skills": [] }
    });
    let updated = config_store.apply_patch(&patch)?;
    Ok(compute_snapshot(&updated, lyrel_home))
}

/// Saves `selection`, returning `confirmationRequired.removals` if any previously active skill
/// would be deselected without being listed in `confirmed_removals`.
pub fn save_selection(
    config_store: &DaemonConfigStore,
    lyrel_home: &Path,
    selection: AgentSkillSelection,
    confirmed_removals: &[String],
) -> Result<SkillsSaveResultDto, DaemonConfigError> {
    let current_cfg = config_store.get();
    let current = compute_snapshot(&current_cfg, lyrel_home);

    let next_set: BTreeSet<&str> = match &selection {
        AgentSkillSelection::All => current.available.iter().map(String::as_str).collect(),
        AgentSkillSelection::Custom { skills } => skills.iter().map(String::as_str).collect(),
    };
    let confirmed: BTreeSet<&str> = confirmed_removals.iter().map(String::as_str).collect();

    let unconfirmed_removals: Vec<String> = current
        .installed
        .iter()
        .filter(|name| !next_set.contains(name.as_str()))
        .filter(|name| !confirmed.contains(name.as_str()))
        .cloned()
        .collect();

    if !unconfirmed_removals.is_empty() {
        return Ok(SkillsSaveResultDto {
            state: current.state,
            ops: current.ops,
            available: current.available,
            installed: current.installed,
            selection: current.selection,
            confirmation_required: Some(SkillsConfirmationRequired {
                removals: unconfirmed_removals,
            }),
        });
    }

    let sel_value = serde_json::to_value(&selection).unwrap_or_else(|_| json!({ "mode": "all" }));
    let patch = json!({ "skillsSelection": sel_value });
    let updated_cfg = config_store.apply_patch(&patch)?;
    let next_snap = compute_snapshot(&updated_cfg, lyrel_home);
    Ok(SkillsSaveResultDto {
        state: next_snap.state,
        ops: next_snap.ops,
        available: next_snap.available,
        installed: next_snap.installed,
        selection: next_snap.selection,
        confirmation_required: None,
    })
}

/// Imports a legacy skill selection ONLY when `skillsSelection` is not yet persisted in config.
pub fn import_legacy_selection_if_unset(
    config_store: &DaemonConfigStore,
    selection: AgentSkillSelection,
) -> Result<(bool, AgentSkillSelection), DaemonConfigError> {
    let current_cfg = config_store.get();
    if current_cfg.get("skillsSelection").is_some() {
        return Ok((
            false,
            coerce_skill_selection(current_cfg.get("skillsSelection")),
        ));
    }
    let sel_value = serde_json::to_value(&selection).unwrap_or_else(|_| json!({ "mode": "all" }));
    let patch = json!({ "skillsSelection": sel_value });
    let updated = config_store.apply_patch(&patch)?;
    Ok((true, coerce_skill_selection(updated.get("skillsSelection"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn open_store(home: &TempDir, initial: Value) -> DaemonConfigStore {
        let store = DaemonConfigStore::open(home.path());
        if let Some(obj) = initial.as_object()
            && !obj.is_empty()
        {
            store.apply_patch(&initial).expect("seed config");
        }
        store
    }

    #[test]
    fn get_status_merges_config_and_skills_dir_and_defaults_to_all() {
        let home = TempDir::new().unwrap();
        fs::create_dir_all(home.path().join("skills/custom-skill")).unwrap();
        fs::create_dir_all(home.path().join("skills/.hidden")).unwrap();
        let store = open_store(
            &home,
            json!({ "availableSkills": ["zeta", "alpha"], "unrelated": true }),
        );

        let snap = get_status(&store, home.path());
        assert_eq!(snap.state, "up-to-date");
        assert_eq!(snap.selection, AgentSkillSelection::All);
        assert_eq!(snap.available, vec!["alpha", "custom-skill", "zeta"]);
        assert_eq!(snap.installed, vec!["alpha", "custom-skill", "zeta"]);
    }

    #[test]
    fn save_selection_requires_confirmation_for_removals_then_persists() {
        let home = TempDir::new().unwrap();
        let store = open_store(
            &home,
            json!({ "availableSkills": ["advisor", "handoff", "committee"], "keepMe": 42 }),
        );

        let first = save_selection(
            &store,
            home.path(),
            AgentSkillSelection::Custom {
                skills: vec!["advisor".to_owned()],
            },
            &[],
        )
        .unwrap();
        assert_eq!(
            first.confirmation_required,
            Some(SkillsConfirmationRequired {
                removals: vec!["committee".to_owned(), "handoff".to_owned()],
            })
        );
        // Must not mutate persisted selection before confirmation.
        assert_eq!(
            get_status(&store, home.path()).selection,
            AgentSkillSelection::All
        );

        let second = save_selection(
            &store,
            home.path(),
            AgentSkillSelection::Custom {
                skills: vec!["advisor".to_owned()],
            },
            &["committee".to_owned(), "handoff".to_owned()],
        )
        .unwrap();
        assert!(second.confirmation_required.is_none());
        assert_eq!(second.installed, vec!["advisor"]);
        assert_eq!(store.get()["keepMe"], json!(42));
    }

    #[test]
    fn uninstall_and_import_legacy_selection_are_atomic_and_idempotent() {
        let home = TempDir::new().unwrap();
        let store = open_store(&home, json!({ "availableSkills": ["advisor", "handoff"] }));

        let (imported_first, sel_first) = import_legacy_selection_if_unset(
            &store,
            AgentSkillSelection::Custom {
                skills: vec!["advisor".to_owned()],
            },
        )
        .unwrap();
        assert!(imported_first);
        assert_eq!(
            sel_first,
            AgentSkillSelection::Custom {
                skills: vec!["advisor".to_owned()],
            }
        );

        let (imported_second, sel_second) =
            import_legacy_selection_if_unset(&store, AgentSkillSelection::All).unwrap();
        assert!(!imported_second);
        assert_eq!(sel_second, sel_first);

        let uninstalled = uninstall(&store, home.path()).unwrap();
        assert_eq!(uninstalled.state, "not-installed");
        assert!(uninstalled.installed.is_empty());
    }
}
