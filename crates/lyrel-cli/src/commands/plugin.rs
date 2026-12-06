use std::fmt::Write as _;

use anyhow::Result;
use lyrel_luau::check::{PluginCheckReport, check_plugin_dir};
use lyrel_luau::manifest::DiagnosticSeverity;
use serde_json::json;

use super::{Outcome, Report, report};
use crate::cli::{PluginArgs, PluginCmd};

pub(super) fn execute(args: PluginArgs) -> Result<Outcome> {
    match args.command {
        PluginCmd::Check { dir } => check_dir(&dir),
    }
}

fn check_dir(dir: &std::path::Path) -> Result<Outcome> {
    let validation = check_plugin_dir(dir);
    let rep = format_report(dir, &validation);
    if validation.valid {
        report(rep.human, rep.json)
    } else {
        Ok(Outcome::Exit(1, rep))
    }
}

fn format_report(dir: &std::path::Path, validation: &PluginCheckReport) -> Report {
    let mut human = String::new();
    if validation.valid {
        let id = validation.plugin_id.as_deref().unwrap_or("unknown");
        let api = validation.api_version.unwrap_or(1);
        let _ = writeln!(
            human,
            "OK: {} (plugin {id}, api v{api}, host={}, window={})",
            dir.display(),
            validation.has_host_script,
            validation.has_window_script
        );
    } else {
        let _ = writeln!(
            human,
            "INVALID: {} ({} diagnostic{})",
            dir.display(),
            validation.diagnostics.len(),
            if validation.diagnostics.len() == 1 {
                ""
            } else {
                "s"
            }
        );
    }
    for diag in &validation.diagnostics {
        let sev = match diag.severity {
            DiagnosticSeverity::Error => "error",
            DiagnosticSeverity::Warning => "warning",
        };
        let loc = match diag.line {
            Some(line) => format!("{}:{line}", diag.file),
            None => diag.file.clone(),
        };
        let _ = writeln!(human, "  [{sev}] {} at {loc}: {}", diag.code, diag.message);
    }

    let json = json!({
        "dir": dir.display().to_string(),
        "valid": validation.valid,
        "plugin_id": validation.plugin_id,
        "api_version": validation.api_version,
        "has_host_script": validation.has_host_script,
        "has_window_script": validation.has_window_script,
        "diagnostics": validation.diagnostics,
    });

    Report { human, json }
}
