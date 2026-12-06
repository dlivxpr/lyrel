use std::fmt::Write as _;

use anyhow::Result;
use lyrel_wire::layout::{
    DiagnosticSeverity, LayoutDiagnostic, LayoutValidationReport, validate_layout_str,
};
use serde_json::json;

use super::{Outcome, Report, report};
use crate::cli::{LayoutArgs, LayoutCmd};

pub(super) fn execute(args: LayoutArgs) -> Result<Outcome> {
    match args.command {
        LayoutCmd::Check { file } => check_file(&file),
    }
}

fn check_file(file: &std::path::Path) -> Result<Outcome> {
    let raw = match std::fs::read_to_string(file) {
        Ok(contents) => contents,
        Err(err) => {
            let diag = LayoutDiagnostic {
                code: "E_IO".to_owned(),
                severity: DiagnosticSeverity::Error,
                path: "/".to_owned(),
                message: format!("failed to read {}: {err}", file.display()),
            };
            let validation = LayoutValidationReport {
                valid: false,
                schema_version: None,
                layout_name: None,
                diagnostics: vec![diag],
            };
            return Ok(Outcome::Exit(1, format_report(file, &validation)));
        }
    };

    let (_layout, validation) = validate_layout_str(&raw);
    let rep = format_report(file, &validation);
    if validation.valid {
        report(rep.human, rep.json)
    } else {
        Ok(Outcome::Exit(1, rep))
    }
}

fn format_report(file: &std::path::Path, validation: &LayoutValidationReport) -> Report {
    let mut human = String::new();
    if validation.valid {
        let name = validation.layout_name.as_deref().unwrap_or("default");
        let ver = validation.schema_version.unwrap_or(1);
        let _ = writeln!(human, "OK: {} ({name}, schema v{ver})", file.display());
    } else {
        let _ = writeln!(
            human,
            "INVALID: {} ({} diagnostic{})",
            file.display(),
            validation.diagnostics.len(),
            if validation.diagnostics.len() == 1 {
                ""
            } else {
                "s"
            }
        );
        for diag in &validation.diagnostics {
            let sev = match diag.severity {
                DiagnosticSeverity::Error => "error",
                DiagnosticSeverity::Warning => "warning",
            };
            let _ = writeln!(
                human,
                "  [{sev}] {} at {}: {}",
                diag.code, diag.path, diag.message
            );
        }
    }

    let json = json!({
        "file": file.display().to_string(),
        "valid": validation.valid,
        "schema_version": validation.schema_version,
        "layout_name": validation.layout_name,
        "diagnostics": validation.diagnostics,
    });

    Report { human, json }
}
