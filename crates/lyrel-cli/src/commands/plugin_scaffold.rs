//! Scaffolding generator for `lyrel plugin init`.

use std::fs;
use std::path::Path;

use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, parse_plugin_manifest, validate_plugin_id,
};
use serde_json::{Value, json};

use crate::exit_code::CliError;

pub(crate) fn scaffold_plugin(
    dir: &Path,
    id_override: Option<&str>,
    name_override: Option<&str>,
    version: &str,
    force: bool,
) -> Result<Value, CliError> {
    let raw_id = id_override
        .map(str::to_owned)
        .or_else(|| dir.file_name().and_then(|s| s.to_str()).map(str::to_owned))
        .ok_or_else(|| CliError::usage("INVALID_ID", "could not infer plugin id; pass --id"))?;
    validate_plugin_id(&raw_id)
        .map_err(|err| CliError::from_daemon_code(err.code.as_str(), err.message))?;

    let manifest_path = dir.join(PLUGIN_MANIFEST_FILENAME);
    let entry_path = dir.join("server.sh");
    if !force && (manifest_path.exists() || entry_path.exists()) {
        return Err(CliError::usage(
            "INVALID_ARGS",
            format!(
                "plugin directory '{}' already contains plugin files (pass --force to overwrite)",
                dir.display()
            ),
        ));
    }
    fs::create_dir_all(dir)
        .map_err(|err| CliError::runtime("IO_ERROR", format!("create dir failed: {err}")))?;

    let display_name = name_override.unwrap_or(&raw_id);
    let manifest_json = json!({
        "id": raw_id,
        "name": display_name,
        "version": version,
        "lyrel": ">=0.1.0 <2.0.0",
        "server": "server.sh",
    });
    let encoded = serde_json::to_string_pretty(&manifest_json)
        .map_err(|err| CliError::runtime("JSON_ERROR", err.to_string()))?;
    parse_plugin_manifest(&encoded)
        .map_err(|err| CliError::from_daemon_code(err.code.as_str(), err.message))?;

    fs::write(&manifest_path, format!("{encoded}\n"))
        .map_err(|err| CliError::runtime("IO_ERROR", err.to_string()))?;
    fs::write(&entry_path, "#!/bin/sh\n# Lyrel plugin server entry\n")
        .map_err(|err| CliError::runtime("IO_ERROR", err.to_string()))?;

    Ok(json!({
        "ok": true,
        "id": raw_id,
        "dir": dir.to_string_lossy(),
        "manifestPath": manifest_path.to_string_lossy(),
        "entryPath": entry_path.to_string_lossy(),
    }))
}
