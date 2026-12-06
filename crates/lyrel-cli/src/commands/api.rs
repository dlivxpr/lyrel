use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use lyrel_client::PushClient;
use serde_json::json;

use super::{Outcome, report};
use crate::cli::{ApiArgs, ApiCmd};

fn resolve_runtime_dir(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Some(env_dir) = std::env::var_os("LYREL_NEXT_STATE_DIR")
        && !env_dir.is_empty()
    {
        return Ok(PathBuf::from(env_dir));
    }
    if let Some(config_dir) = lyrel_protocol::core::config::config_dir_path() {
        let next = config_dir.join("next");
        if next.join("terminal-runtime-v2.json").exists() {
            return Ok(next);
        }
        return Ok(config_dir);
    }
    bail!("unable to locate Next runtime state directory; pass --runtime-dir or set LYREL_NEXT_STATE_DIR")
}

pub(super) fn execute(args: ApiArgs, machine: Option<&str>) -> Result<Outcome> {
    if let ApiCmd::Export { out } = args.command {
        let base_dir = out
            .or_else(lyrel_protocol::core::config::config_dir_path)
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
    if machine.is_some() {
        bail!("`lyrel api` targets a local Next runtime state directory (--runtime-dir)");
    }
    let state_dir = resolve_runtime_dir(args.runtime_dir)?;
    let mut client = PushClient::connect(&state_dir)
        .with_context(|| format!("connecting to Next runtime at {}", state_dir.display()))?;
    match args.command {
        ApiCmd::Export { .. } => unreachable!(),
        ApiCmd::List => {
            let catalog = client.api_list()?;
            let mut human = format!(
                "Lyrel Next Runtime API (v{}, capabilities: {})\n",
                catalog.protocol_version,
                catalog.capabilities.join(", ")
            );
            for method in &catalog.methods {
                let perms: Vec<String> = method
                    .permissions
                    .iter()
                    .map(|p| serde_json::to_string(p).unwrap_or_default().trim_matches('"').to_owned())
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
