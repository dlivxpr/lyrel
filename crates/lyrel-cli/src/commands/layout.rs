use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use lyrel_wire::layout::{
    DiagnosticSeverity, LayoutDiagnostic, LayoutValidationReport, validate_layout_str,
};
use serde_json::json;
use uuid::Uuid;

use super::{Outcome, Report, report};
use crate::cli::{LayoutArgs, LayoutCmd};
use crate::runtime_client;

pub(super) fn execute(
    args: LayoutArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    match args.command {
        LayoutCmd::Check { file } => check_file(&file),
        LayoutCmd::List => {
            let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
            let workspaces = client.list_workspaces()?;
            let mut human = String::new();
            for ws in &workspaces {
                let _ = writeln!(
                    human,
                    "{}  host={}  rev={}  blocks={}",
                    ws.workspace_id, ws.owner_host, ws.layout_rev, ws.block_count
                );
            }
            report(human, json!({ "workspaces": workspaces }))
        }
        LayoutCmd::Show { workspace_id } => {
            let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
            let ws_id = Uuid::parse_str(workspace_id.trim())
                .with_context(|| format!("invalid workspace UUID '{workspace_id}'"))?;
            let layout = client.workspace_snapshot(ws_id)?;
            let human = format!(
                "Workspace {} (host {}, rev {}, {} blocks)\n",
                layout.workspace_id,
                layout.owner_host,
                layout.layout_rev,
                layout.blocks.len()
            );
            report(human, serde_json::to_value(&layout)?)
        }
        LayoutCmd::Receipt {
            workspace_id,
            op_id,
        } => {
            let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
            let ws_id = Uuid::parse_str(workspace_id.trim())
                .with_context(|| format!("invalid workspace UUID '{workspace_id}'"))?;
            let op_id = Uuid::parse_str(op_id.trim())
                .with_context(|| format!("invalid op_id UUID '{op_id}'"))?;
            let Some(receipt) = client.workspace_receipt(ws_id, op_id)? else {
                bail!("no stored receipt for op_id {op_id} in workspace {ws_id}");
            };
            let human = format!(
                "receipt op_id={} workspace={} rev={}\n",
                receipt.op_id, receipt.workspace_id, receipt.layout_rev
            );
            report(human, serde_json::to_value(&receipt)?)
        }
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
