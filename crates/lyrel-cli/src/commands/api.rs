use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::{Outcome, report};
use crate::cli::{ApiArgs, ApiCmd};
use crate::runtime_client;

pub(super) fn execute(
    args: ApiArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    if let ApiCmd::Export { out } = args.command {
        let base_dir = out
            .or_else(lyrel_foundation::core::config::config_dir_path)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "unable to determine config directory for runtime-api export; pass --out <DIR>"
                )
            })?;
        let artifacts = lyrel_wire::runtime_api::write_runtime_api_dir(&base_dir)
            .with_context(|| format!("exporting runtime-api into {}", base_dir.display()))?;
        let human = format!(
            "Exported read-only runtime-api to {}:\n  {}\n  {}\n  {}\n",
            artifacts.dir.display(),
            artifacts.openrpc_path.display(),
            artifacts.layout_schema_path.display(),
            artifacts.plugin_types_path.display(),
        );
        let json_value = json!({
            "dir": artifacts.dir.display().to_string(),
            "methods_openrpc": artifacts.openrpc_path.display().to_string(),
            "layout_schema": artifacts.layout_schema_path.display().to_string(),
            "plugin_types": artifacts.plugin_types_path.display().to_string(),
            "readonly": true,
        });
        return report(human, json_value);
    }
    let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
    match args.command {
        ApiCmd::Export { .. } => unreachable!(),
        ApiCmd::List => {
            let catalog = client.api_list()?;
            let mut human = format!(
                "Lyrel Runtime API (v{}, capabilities: {})\n",
                catalog.protocol_version,
                catalog.capabilities.join(", ")
            );
            for method in &catalog.methods {
                let perms: Vec<String> = method
                    .permissions
                    .iter()
                    .map(|p| {
                        serde_json::to_string(p)
                            .unwrap_or_default()
                            .trim_matches('"')
                            .to_owned()
                    })
                    .collect();
                let idem = serde_json::to_string(&method.idempotency)
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_owned();
                writeln!(
                    human,
                    "  {:<28} [{}] ({})  {}",
                    method.name,
                    perms.join(","),
                    idem,
                    method.summary
                )?;
            }
            let json_value = serde_json::to_value(&catalog)?;
            report(human, json_value)
        }
        ApiCmd::Describe { method } => {
            let Some(descriptor) = client.api_describe(&method)? else {
                bail!("unknown runtime API method: {method}");
            };
            let human = format!(
                "{}\n  {}\n  capabilities: {}\n  permissions: {}\n  idempotency: {}\n  params_schema: {}\n  result_schema: {}\n",
                descriptor.name,
                descriptor.summary,
                descriptor.capabilities.join(", "),
                serde_json::to_string(&descriptor.permissions)?,
                serde_json::to_string(&descriptor.idempotency)?,
                serde_json::to_string_pretty(&descriptor.params_schema)?,
                serde_json::to_string_pretty(&descriptor.result_schema)?,
            );
            let json_value = json!({
                "protocol_version": client.protocol_version(),
                "method": descriptor,
            });
            report(human, json_value)
        }
    }
}
