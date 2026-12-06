use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};
use serde_json::json;

use super::{Outcome, report};
use crate::cli::{ApiArgs, ApiCmd};
use crate::next;

pub(super) fn execute(
    args: ApiArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    match args.command {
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
