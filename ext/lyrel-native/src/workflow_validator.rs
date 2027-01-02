//! Pure-Rust, wasm32-clean **Workflow** YAML/IR static validator exposed to TSX as WorkflowValidator.

use lyrel_workflows::conflict::SubjectConflictPolicy;
use lyrel_workflows::validator::{Diagnostic, DiagnosticSeverity};
use lyrel_workflows::yaml::compile_workflow_yaml;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};

/// Maximum workflow YAML payload accepted by client-side validation (`256 KiB`).
pub const MAX_WORKFLOW_YAML_BYTES: usize = 256 * 1024;

// -----------------------------------------------------------------------------
// Workflow YAML/IR client validator (`wasm32`-clean, zero daemon round-trip)
// -----------------------------------------------------------------------------

/// Structured diagnostic returned by workflow YAML compilation or static validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDiagnosticDto {
    /// Severity level (`"error"` or `"warning"`).
    pub severity: String,
    /// Stable programmatic diagnostic code.
    pub code: String,
    /// Dot/index path inside the workflow document (e.g. `"$.states.loop_step"`).
    pub path: String,
    /// Optional 1-indexed source line number.
    pub line: Option<u32>,
    /// Optional 1-indexed source column number.
    pub column: Option<u32>,
    /// Human-readable message explaining the issue.
    pub message: String,
    /// Optional display source path supplied during validation.
    pub source_path: Option<String>,
}

/// Result of client-side `lyrel-workflows` YAML compilation and cycle-safety validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowYamlValidationDto {
    /// Whether the YAML compiled and passed static validation with zero errors.
    pub valid: bool,
    /// Parsed workflow definition identifier when compilation succeeded.
    pub workflow_id: Option<String>,
    /// Declared subject conflict policy (`"signal"`, `"queue"`, `"ignore"`, `"cancel_previous"`).
    pub conflict_policy: Option<String>,
    /// Initial state identifier when compilation succeeded.
    pub initial_state: Option<String>,
    /// Sorted list of declared state identifiers when compilation succeeded.
    pub states: Vec<String>,
    /// Blocking syntax, reference, or bounded-cycle errors.
    pub errors: Vec<WorkflowDiagnosticDto>,
    /// Non-blocking warnings emitted during compilation or validation.
    pub warnings: Vec<WorkflowDiagnosticDto>,
}

/// Stateless client-side workflow YAML/IR validator backed by `lyrel-workflows`.
#[module]
pub struct WorkflowValidator;

#[module]
impl WorkflowValidator {
    /// Validates a workflow YAML document locally (including on Web/`wasm32`) without a daemon round-trip.
    pub fn validate_yaml(yaml: String, source_path: Option<String>) -> WorkflowYamlValidationDto {
        validate_workflow_yaml_local(&yaml, source_path.as_deref())
    }
}

/// Compiles and statically validates workflow YAML using the pure-Rust `lyrel-workflows` crate.
///
/// Catches YAML syntax errors, missing state references, unbounded cycles, and self-referencing
/// `onMaxLoopsExceeded` escapes without contacting any daemon.
pub fn validate_workflow_yaml_local(
    yaml: &str,
    source_path: Option<&str>,
) -> WorkflowYamlValidationDto {
    let source_owned = source_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if yaml.trim().is_empty() {
        return WorkflowYamlValidationDto {
            valid: false,
            workflow_id: None,
            conflict_policy: None,
            initial_state: None,
            states: Vec::new(),
            errors: vec![WorkflowDiagnosticDto {
                severity: "error".to_owned(),
                code: "EMPTY_WORKFLOW".to_owned(),
                path: "$".to_owned(),
                line: None,
                column: None,
                message: "workflow YAML must not be empty".to_owned(),
                source_path: source_owned,
            }],
            warnings: Vec::new(),
        };
    }

    if yaml.len() > MAX_WORKFLOW_YAML_BYTES {
        return WorkflowYamlValidationDto {
            valid: false,
            workflow_id: None,
            conflict_policy: None,
            initial_state: None,
            states: Vec::new(),
            errors: vec![WorkflowDiagnosticDto {
                severity: "error".to_owned(),
                code: "WORKFLOW_TOO_LARGE".to_owned(),
                path: "$".to_owned(),
                line: None,
                column: None,
                message: format!("workflow YAML exceeds {MAX_WORKFLOW_YAML_BYTES} bytes"),
                source_path: source_owned,
            }],
            warnings: Vec::new(),
        };
    }

    match compile_workflow_yaml(yaml) {
        Ok(compiled) => {
            let conflict_policy = compiled
                .ir
                .subject
                .as_ref()
                .map(|s| conflict_policy_str(s.on_conflict).to_owned());
            let mut states: Vec<String> = compiled.ir.states.keys().cloned().collect();
            states.sort();
            let warnings = compiled
                .warnings
                .into_iter()
                .map(|d| map_workflow_diagnostic(d, source_owned.as_deref()))
                .collect();
            WorkflowYamlValidationDto {
                valid: true,
                workflow_id: Some(compiled.ir.id),
                conflict_policy,
                initial_state: Some(compiled.ir.initial),
                states,
                errors: Vec::new(),
                warnings,
            }
        }
        Err(diagnostics) => {
            let mut errors = Vec::new();
            let mut warnings = Vec::new();
            for diag in diagnostics {
                let mapped = map_workflow_diagnostic(diag, source_owned.as_deref());
                if mapped.severity == "warning" {
                    warnings.push(mapped);
                } else {
                    errors.push(mapped);
                }
            }
            WorkflowYamlValidationDto {
                valid: false,
                workflow_id: None,
                conflict_policy: None,
                initial_state: None,
                states: Vec::new(),
                errors,
                warnings,
            }
        }
    }
}

fn conflict_policy_str(policy: SubjectConflictPolicy) -> &'static str {
    match policy {
        SubjectConflictPolicy::Signal => "signal",
        SubjectConflictPolicy::Queue => "queue",
        SubjectConflictPolicy::Ignore => "ignore",
        SubjectConflictPolicy::CancelPrevious => "cancel_previous",
    }
}

fn map_workflow_diagnostic(diag: Diagnostic, source_path: Option<&str>) -> WorkflowDiagnosticDto {
    let severity = match diag.severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
    };
    WorkflowDiagnosticDto {
        severity: severity.to_owned(),
        code: diag.code,
        path: diag.path,
        line: diag.line.and_then(|n| u32::try_from(n).ok()),
        column: diag.column.and_then(|n| u32::try_from(n).ok()),
        message: diag.message,
        source_path: source_path.map(ToOwned::to_owned),
    }
}
