//! `lyrel plugin` CLI subcommand handlers (all 12 subcommands).

use std::path::{Path, PathBuf};

use clap::Subcommand;
use serde_json::{Map, Value, json};

use crate::commands::plugin_scaffold::scaffold_plugin;
use crate::commands::{emit_payload, insert_opt_str};
use crate::daemon_rpc_client::{check_wire_error, obj_map, with_daemon_rpc};
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// Subcommands under `lyrel plugin` (all 12 subcommands).
#[derive(Debug, Subcommand)]
pub enum PluginCommand {
    /// Scaffold a new plugin directory with a valid `lyrel-plugin.json`.
    Init {
        /// Destination directory path.
        dir: PathBuf,
        /// Plugin identifier (defaults to directory basename).
        #[arg(long)]
        id: Option<String>,
        /// Human-readable plugin display name.
        #[arg(long)]
        name: Option<String>,
        /// Initial semantic version.
        #[arg(long, default_value = "0.1.0")]
        version: String,
        /// Overwrite existing manifest/entry files.
        #[arg(long)]
        force: bool,
    },
    /// List installed plugins (or inspect one plugin by ID).
    #[command(alias = "list")]
    Ls {
        /// Optional plugin ID filter.
        id: Option<String>,
    },
    /// Hidden status alias for installed plugins.
    #[command(hide = true)]
    Status {
        /// Optional plugin ID filter.
        id: Option<String>,
    },
    /// Retrieve bounded redacted tail logs for a plugin.
    Logs {
        /// Plugin identifier.
        id: String,
    },
    /// Install a plugin from a local directory or Git source (alias: `add`).
    #[command(alias = "add")]
    Install {
        /// Local directory path or Git repository URL.
        target: Option<String>,
        /// Explicit local directory path.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Explicit Git repository source URL.
        #[arg(long)]
        source: Option<String>,
        /// Override installed plugin ID.
        #[arg(long)]
        id: Option<String>,
        /// Optional Git ref or tag.
        #[arg(long = "ref")]
        git_ref: Option<String>,
        /// Optional subdirectory inside the Git repository.
        #[arg(long)]
        plugin_path: Option<String>,
    },
    /// Preview or apply updates for Git-managed plugins.
    Update {
        /// Optional plugin ID filter.
        id: Option<String>,
        /// Preview update proposals without mutating installed plugins.
        #[arg(long)]
        preview: bool,
    },
    /// Reload a plugin subprocess in place.
    Reload {
        /// Plugin identifier.
        id: String,
    },
    /// Enable an installed plugin.
    Enable {
        /// Plugin identifier.
        id: String,
    },
    /// Disable an installed plugin.
    Disable {
        /// Plugin identifier.
        id: String,
    },
    /// Mark a plugin as required (fail-closed on crash/failure).
    Require {
        /// Plugin identifier.
        id: String,
    },
    /// Clear the required flag from a plugin.
    Unrequire {
        /// Plugin identifier.
        id: String,
    },
    /// Remove an installed plugin (retains `<LYREL_HOME>/plugin-data/<id>`).
    Remove {
        /// Plugin identifier.
        id: String,
    },
}

/// Dispatches `lyrel plugin`.
pub fn cmd_plugin(
    home: &Path,
    host: Option<&str>,
    command: &PluginCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        PluginCommand::Init {
            dir,
            id,
            name,
            version,
            force,
        } => scaffold_plugin(dir, id.as_deref(), name.as_deref(), version, *force)?,
        PluginCommand::Ls { id } | PluginCommand::Status { id } => {
            let filter_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed("plugin.list.request", Map::new(), "plugin.list.response")
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                if let Some(target) = filter_id {
                    let plugins: Vec<Value> = resp
                        .get("plugins")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|p| p.get("id").and_then(Value::as_str) == Some(target.as_str()))
                        .collect();
                    if plugins.is_empty() {
                        return Err(CliError::not_found(
                            "PLUGIN_NOT_FOUND",
                            format!("plugin '{target}' is not installed"),
                        ));
                    }
                    Ok(json!({
                        "ok": true,
                        "plugins": plugins,
                        "pluginsEnabled": resp.get("pluginsEnabled").cloned().unwrap_or(Value::Null),
                    }))
                } else {
                    Ok(resp)
                }
            })?
        }
        PluginCommand::Logs { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "plugin.logs.get.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.logs.get.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Install {
            target,
            path,
            source,
            id,
            git_ref,
            plugin_path,
        } => {
            let (is_dir, spec) = if let Some(p) = path {
                (true, p.to_string_lossy().into_owned())
            } else if let Some(s) = source {
                (false, s.clone())
            } else if let Some(t) = target {
                (Path::new(t).exists(), t.clone())
            } else {
                return Err(CliError::usage(
                    "INVALID_ARGS",
                    "specify a plugin directory path, Git source URL, --path, or --source",
                ));
            };
            let id_override = id.clone();
            let git_ref = git_ref.clone();
            let plugin_path = plugin_path.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = if is_dir {
                    let mut body = obj_map(json!({ "path": spec }));
                    insert_opt_str(&mut body, "id", id_override.as_deref());
                    rpc.request_typed(
                        "plugin.directory.install.request",
                        body,
                        "plugin.directory.install.response",
                    )
                    .await?
                } else {
                    let mut body = obj_map(json!({ "source": spec }));
                    insert_opt_str(&mut body, "id", id_override.as_deref());
                    insert_opt_str(&mut body, "ref", git_ref.as_deref());
                    insert_opt_str(&mut body, "pluginPath", plugin_path.as_deref());
                    rpc.request_typed(
                        "plugin.source.install.request",
                        body,
                        "plugin.source.install.response",
                    )
                    .await?
                };
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Update { id, preview } => {
            let id = id.clone();
            let preview = *preview;
            with_daemon_rpc(home, host, |mut rpc| async move {
                let mut body = Map::new();
                insert_opt_str(&mut body, "pluginId", id.as_deref());
                let resp = if preview {
                    rpc.request_typed(
                        "plugin.source.update.preview.request",
                        body,
                        "plugin.source.update.preview.response",
                    )
                    .await?
                } else {
                    rpc.request_typed(
                        "plugin.source.update.request",
                        body,
                        "plugin.source.update.response",
                    )
                    .await?
                };
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Reload { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "plugin.reload.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.reload.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Enable { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "plugin.enable.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.enable.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Disable { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "plugin.disable.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.disable.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Require { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "plugin.set_required.request",
                        obj_map(json!({ "pluginId": id, "required": true })),
                        "plugin.set_required.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Unrequire { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "plugin.set_required.request",
                        obj_map(json!({ "pluginId": id, "required": false })),
                        "plugin.set_required.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Remove { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "plugin.remove.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.remove.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(plugins) = p.get("plugins").and_then(Value::as_array) {
            if plugins.is_empty() {
                return "No plugins installed".to_owned();
            }
            plugins
                .iter()
                .map(|pl| {
                    format!(
                        "{} {} [{}]{}",
                        pl["id"].as_str().unwrap_or(""),
                        pl["version"].as_str().unwrap_or(""),
                        pl["state"].as_str().unwrap_or(""),
                        if pl["required"].as_bool() == Some(true) {
                            " (required)"
                        } else {
                            ""
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(entries) = p.get("entries").and_then(Value::as_array) {
            if entries.is_empty() {
                return "No log entries".to_owned();
            }
            entries
                .iter()
                .map(|e| {
                    format!(
                        "{} [{}] {}",
                        e["timestamp"].as_str().unwrap_or(""),
                        e["level"].as_str().unwrap_or(""),
                        e["message"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(plugin) = p.get("plugin") {
            format!(
                "{} [{}]",
                plugin["id"].as_str().unwrap_or(""),
                plugin["state"].as_str().unwrap_or("")
            )
        } else if p.get("removed").and_then(Value::as_bool) == Some(true) {
            format!("Removed {}", p["pluginId"].as_str().unwrap_or(""))
        } else {
            p.to_string()
        }
    });
    Ok(())
}
