//! Scans and manages declarative trigger/workflow definitions under `.lyrel/triggers/`
//! (with compatibility fallback to `.paseo/triggers/`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::session::workflows::{
    WorkflowDefinitionSource, WorkflowDefinitionSummary, WorkflowDiagnostic,
    WorkflowDiagnosticSeverity,
};
use lyrel_workflows::yaml::compile_workflow_yaml;

use crate::triggers::{
    MAX_TRIGGER_YAML_BYTES, TriggerSourceDir, delete_trigger, resolve_triggers_dir,
    validate_trigger_file_name,
};

use super::runtime::{
    WorkflowRuntime, WorkflowRuntimeError, map_conflict_policy, project_diagnostic,
};
use super::sqlite_store::{KEY_DEF_PREFIX, meta_delete};

impl WorkflowRuntime {
    /// Retrieves the editable YAML source and summary for a workflow definition.
    pub fn get_definition_yaml(
        &self,
        workflow_id: &str,
        project_root: Option<&Path>,
    ) -> Result<Option<(WorkflowDefinitionSummary, String)>, WorkflowRuntimeError> {
        if let Some(root) = project_root
            && let Some((source_dir, dir_path)) = resolve_triggers_dir(root)
            && let Ok(entries) = fs::read_dir(&dir_path)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if validate_trigger_file_name(&name).is_err() {
                    continue;
                }
                let Ok(raw_yaml) = fs::read_to_string(&path) else {
                    continue;
                };
                let yaml = raw_yaml
                    .strip_prefix('\u{FEFF}')
                    .unwrap_or(&raw_yaml)
                    .to_owned();
                let rel_path = format!("{}/{}", source_dir.relative_path(), name);
                let source = match source_dir {
                    TriggerSourceDir::Lyrel => WorkflowDefinitionSource::LyrelTriggers,
                    TriggerSourceDir::PaseoCompat => WorkflowDefinitionSource::PaseoTriggers,
                };
                match compile_workflow_yaml(&yaml) {
                    Ok(compiled) if compiled.ir.id == workflow_id => {
                        return Ok(Some((
                            WorkflowDefinitionSummary {
                                id: compiled.ir.id.clone(),
                                name: Some(compiled.ir.id),
                                source,
                                source_path: Some(rel_path),
                                on_conflict: compiled
                                    .ir
                                    .subject
                                    .as_ref()
                                    .map(|s| map_conflict_policy(s.on_conflict)),
                                valid: true,
                                diagnostics: compiled
                                    .warnings
                                    .into_iter()
                                    .map(project_diagnostic)
                                    .collect(),
                            },
                            yaml,
                        )));
                    }
                    Err(diags) if name == workflow_id => {
                        return Ok(Some((
                            WorkflowDefinitionSummary {
                                id: name.clone(),
                                name: Some(name),
                                source,
                                source_path: Some(rel_path),
                                on_conflict: None,
                                valid: false,
                                diagnostics: diags.into_iter().map(project_diagnostic).collect(),
                            },
                            yaml,
                        )));
                    }
                    _ => {}
                }
            }
        }

        if let Some(def) = self.load_persisted_definition(workflow_id)?
            && let Some(yaml) = def.raw_yaml
        {
            let summary = WorkflowDefinitionSummary {
                id: def.ir.id.clone(),
                name: Some(def.ir.id),
                source: def.source,
                source_path: def.source_path,
                on_conflict: def
                    .ir
                    .subject
                    .as_ref()
                    .map(|s| map_conflict_policy(s.on_conflict)),
                valid: true,
                diagnostics: Vec::new(),
            };
            return Ok(Some((summary, yaml)));
        }

        Ok(None)
    }

    /// Deletes a workflow definition from daemon storage and (when `project_root` is provided)
    /// removes any matching `.lyrel/triggers/*.yml` / `.paseo/triggers/*.yml` file.
    pub fn delete_definition(
        &self,
        workflow_id: &str,
        project_root: Option<&Path>,
    ) -> Result<bool, WorkflowRuntimeError> {
        let persisted = self.load_persisted_definition(workflow_id)?;
        let mut removed = false;

        if let Some(root) = project_root {
            if let Some(ref def) = persisted
                && let Some(ref sp) = def.source_path
                && let Some(file_name) = Path::new(sp).file_name().and_then(|s| s.to_str())
                && delete_trigger(root, file_name).unwrap_or(false)
            {
                removed = true;
            }
            if validate_trigger_file_name(workflow_id).is_ok()
                && delete_trigger(root, workflow_id).unwrap_or(false)
            {
                removed = true;
            }
            if !removed
                && let Some((_, dir_path)) = resolve_triggers_dir(root)
                && let Ok(entries) = fs::read_dir(&dir_path)
            {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if validate_trigger_file_name(&name).is_err() {
                        continue;
                    }
                    let Ok(raw_yaml) = fs::read_to_string(&path) else {
                        continue;
                    };
                    let yaml = raw_yaml.strip_prefix('\u{FEFF}').unwrap_or(&raw_yaml);
                    if let Ok(compiled) = compile_workflow_yaml(yaml)
                        && compiled.ir.id == workflow_id
                        && delete_trigger(root, &name).unwrap_or(false)
                    {
                        removed = true;
                        break;
                    }
                }
            }
        }

        let db_removed = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let unregistered = m.unregister_workflow(workflow_id);
            let db = m.store().db();
            let deleted_meta = meta_delete(&db, format!("{KEY_DEF_PREFIX}{workflow_id}"))?;
            unregistered || deleted_meta
        };

        self.step_specs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(wf, _), _| wf != workflow_id);

        Ok(removed || db_removed)
    }

    /// Lists all registered definitions plus optional project triggers from `.lyrel/triggers/`
    /// (falling back to `.paseo/triggers/` when absent), registering valid project definitions.
    pub fn list_definitions(
        &self,
        project_root: Option<&Path>,
    ) -> Result<Vec<WorkflowDefinitionSummary>, WorkflowRuntimeError> {
        let mut by_id: BTreeMap<String, WorkflowDefinitionSummary> = BTreeMap::new();
        let mut extras: Vec<WorkflowDefinitionSummary> = Vec::new();

        // Load persisted definitions from agent_storage_meta.
        // When `project_root` is provided, only keep Daemon definitions unconditionally;
        // trigger-sourced definitions are verified against the active project directory below
        // so deleted `.lyrel/triggers/*.yml` files never remain as stale ghosts.
        let persisted = self.load_persisted_definitions()?;
        for def in persisted {
            if project_root.is_some() && def.source != WorkflowDefinitionSource::Daemon {
                continue;
            }
            by_id.insert(
                def.ir.id.clone(),
                WorkflowDefinitionSummary {
                    id: def.ir.id.clone(),
                    name: Some(def.ir.id.clone()),
                    source: def.source,
                    source_path: def.source_path,
                    on_conflict: def
                        .ir
                        .subject
                        .as_ref()
                        .map(|s| map_conflict_policy(s.on_conflict)),
                    valid: true,
                    diagnostics: Vec::new(),
                },
            );
        }

        if let Some(root) = project_root
            && let Some((source_dir, dir_path)) = resolve_triggers_dir(root)
        {
            let source = match source_dir {
                TriggerSourceDir::Lyrel => WorkflowDefinitionSource::LyrelTriggers,
                TriggerSourceDir::PaseoCompat => WorkflowDefinitionSource::PaseoTriggers,
            };
            if let Ok(entries) = fs::read_dir(&dir_path) {
                let mut files: Vec<(String, PathBuf)> = entries
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let path = e.path();
                        let meta = fs::symlink_metadata(&path).ok()?;
                        if meta.file_type().is_symlink() || !meta.is_file() {
                            return None;
                        }
                        let name = e.file_name().to_string_lossy().into_owned();
                        if validate_trigger_file_name(&name).is_ok() {
                            Some((name, path))
                        } else {
                            None
                        }
                    })
                    .collect();
                files.sort_by(|a, b| a.0.cmp(&b.0));

                for (name, path) in files {
                    let rel_path = format!("{}/{}", source_dir.relative_path(), name);
                    let Ok(bytes) = fs::read(&path) else {
                        continue;
                    };
                    if bytes.len() > MAX_TRIGGER_YAML_BYTES {
                        extras.push(WorkflowDefinitionSummary {
                            id: name.clone(),
                            name: Some(name),
                            source,
                            source_path: Some(rel_path),
                            on_conflict: None,
                            valid: false,
                            diagnostics: vec![WorkflowDiagnostic {
                                severity: WorkflowDiagnosticSeverity::Error,
                                code: "TRIGGER_TOO_LARGE".to_owned(),
                                path: "$".to_owned(),
                                line: None,
                                column: None,
                                message: format!(
                                    "trigger YAML exceeds {MAX_TRIGGER_YAML_BYTES} bytes"
                                ),
                            }],
                        });
                        continue;
                    }
                    let Ok(raw_yaml) = String::from_utf8(bytes) else {
                        continue;
                    };
                    let yaml = raw_yaml
                        .strip_prefix('\u{FEFF}')
                        .unwrap_or(&raw_yaml)
                        .to_owned();
                    match compile_workflow_yaml(&yaml) {
                        Ok(compiled) => {
                            let id = compiled.ir.id.clone();
                            let on_conflict = compiled
                                .ir
                                .subject
                                .as_ref()
                                .map(|s| map_conflict_policy(s.on_conflict));
                            let warnings = compiled
                                .warnings
                                .into_iter()
                                .map(project_diagnostic)
                                .collect();
                            let _ = self.register_workflow_with_source_yaml(
                                compiled.ir,
                                source,
                                Some(rel_path.clone()),
                                Some(yaml),
                            );
                            by_id.insert(
                                id.clone(),
                                WorkflowDefinitionSummary {
                                    id: id.clone(),
                                    name: Some(id),
                                    source,
                                    source_path: Some(rel_path),
                                    on_conflict,
                                    valid: true,
                                    diagnostics: warnings,
                                },
                            );
                        }
                        Err(diags) => {
                            extras.push(WorkflowDefinitionSummary {
                                id: name.clone(),
                                name: Some(name),
                                source,
                                source_path: Some(rel_path),
                                on_conflict: None,
                                valid: false,
                                diagnostics: diags.into_iter().map(project_diagnostic).collect(),
                            });
                        }
                    }
                }
            }
        }

        let mut out: Vec<WorkflowDefinitionSummary> = by_id.into_values().collect();
        out.extend(extras);
        Ok(out)
    }
}

pub(crate) fn user_paseo_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".paseo"))
}
