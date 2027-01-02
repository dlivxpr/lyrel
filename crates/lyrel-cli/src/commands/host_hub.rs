//! `lyrel host` and `lyrel hub` CLI subcommand handlers.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use lyrel_daemon::hub_controller::{HubCliAuthStore, normalize_hub_url};
use serde_json::{Map, Value, json};

use crate::commands::{emit_payload, insert_opt_str, parse_kv_meta, read_secret_line};
use crate::daemon_rpc_client::{obj_map, with_daemon_rpc};
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// Subcommands under `lyrel host`.
#[derive(Debug, Subcommand)]
pub enum HostCommand {
    /// List registered connected hosts.
    #[command(alias = "list")]
    Ls,
    /// Register a new connected host.
    Add {
        /// Connection URI or invite link.
        connection: String,
        /// Optional display label.
        #[arg(long)]
        label: Option<String>,
        /// Optional deduplication key scoped to the caller.
        #[arg(long)]
        source_key: Option<String>,
        /// Metadata entries formatted as `key=value`.
        #[arg(long = "meta")]
        meta: Vec<String>,
    },
    /// Update a registered connected host.
    Update {
        /// Host registration ID.
        registration_id: String,
        /// New display label.
        #[arg(long, conflicts_with = "clear_label")]
        label: Option<String>,
        /// Clear the display label.
        #[arg(long)]
        clear_label: bool,
        /// Replacement connection string.
        #[arg(long)]
        connection: Option<String>,
        /// Unpin and replace remote identity (requires `--connection`).
        #[arg(long)]
        replace_identity: bool,
        /// Set enabled state (`true` or `false`).
        #[arg(long)]
        enabled: Option<bool>,
        /// Replacement metadata entries formatted as `key=value`.
        #[arg(long = "meta")]
        meta: Vec<String>,
    },
    /// Inspect one connected host registration by ID (or `serverId`).
    Inspect {
        /// Host registration ID or `serverId`.
        id: String,
    },
    /// Enable a connected host registration.
    Enable {
        /// Host registration ID.
        id: String,
    },
    /// Disable a connected host registration.
    Disable {
        /// Host registration ID.
        id: String,
    },
    /// Remove a connected host registration.
    Rm {
        /// Host registration ID.
        id: String,
    },
}

/// Dispatches `lyrel host`.
pub fn cmd_host(
    home: &Path,
    host: Option<&str>,
    command: &HostCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        HostCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed("hosts.list.request", Map::new(), "hosts.list.response")
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        HostCommand::Add {
            connection,
            label,
            source_key,
            meta,
        } => {
            let metadata = parse_kv_meta(meta)?;
            let mut input = obj_map(json!({ "connection": connection }));
            insert_opt_str(&mut input, "label", label.as_deref());
            insert_opt_str(&mut input, "sourceKey", source_key.as_deref());
            if !metadata.is_empty() {
                input.insert("metadata".to_owned(), json!(metadata));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hosts.add.request",
                        obj_map(json!({ "input": input })),
                        "hosts.add.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Update {
            registration_id,
            label,
            clear_label,
            connection,
            replace_identity,
            enabled,
            meta,
        } => {
            let mut patch = Map::new();
            if *clear_label {
                patch.insert("label".to_owned(), Value::Null);
            } else if let Some(l) = label {
                patch.insert("label".to_owned(), json!(l));
            }
            if let Some(c) = connection {
                patch.insert("connection".to_owned(), json!(c));
            }
            if *replace_identity {
                patch.insert("replaceIdentity".to_owned(), json!(true));
            }
            if let Some(e) = enabled {
                patch.insert("enabled".to_owned(), json!(e));
            }
            if !meta.is_empty() {
                patch.insert("metadata".to_owned(), json!(parse_kv_meta(meta)?));
            }
            let reg_id = registration_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hosts.update.request",
                        obj_map(json!({ "registrationId": reg_id, "patch": patch })),
                        "hosts.update.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Inspect { id } => {
            let target = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed("hosts.list.request", Map::new(), "hosts.list.response")
                    .await?;
                rpc.close().await;
                let hosts = resp["directory"]["hosts"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let found = hosts.into_iter().find(|h| {
                    h.get("registrationId").and_then(Value::as_str) == Some(target.as_str())
                        || h.get("serverId").and_then(Value::as_str) == Some(target.as_str())
                });
                match found {
                    Some(h) => Ok(json!({ "ok": true, "host": h })),
                    None => Err(CliError::not_found(
                        "HOST_UNKNOWN",
                        format!("connected host '{target}' not found"),
                    )),
                }
            })?
        }
        HostCommand::Enable { id } => {
            let reg_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hosts.update.request",
                        obj_map(json!({ "registrationId": reg_id, "patch": { "enabled": true } })),
                        "hosts.update.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Disable { id } => {
            let reg_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hosts.update.request",
                        obj_map(json!({ "registrationId": reg_id, "patch": { "enabled": false } })),
                        "hosts.update.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Rm { id } => {
            let reg_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hosts.remove.request",
                        obj_map(json!({ "registrationId": reg_id })),
                        "hosts.remove.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(list) = p
            .get("directory")
            .and_then(|d| d.get("hosts"))
            .and_then(Value::as_array)
        {
            if list.is_empty() {
                return "No connected hosts".to_owned();
            }
            list.iter()
                .map(|h| {
                    format!(
                        "{} [{}] {}",
                        h["registrationId"].as_str().unwrap_or(""),
                        h["status"].as_str().unwrap_or(""),
                        h["label"]
                            .as_str()
                            .or_else(|| h["targetDescription"].as_str())
                            .unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(h) = p.get("host") {
            format!(
                "{} [{}] {}",
                h["registrationId"].as_str().unwrap_or(""),
                h["status"].as_str().unwrap_or(""),
                h["label"].as_str().unwrap_or("")
            )
        } else {
            "OK".to_owned()
        }
    });
    Ok(())
}

/// Subcommands under `lyrel hub`.
#[derive(Debug, Subcommand)]
pub enum HubCommand {
    /// Store a human CLI credential in isolated `$LYREL_HOME/hub-cli-auth.json`.
    Login {
        /// Hub origin URL.
        #[arg(long)]
        url: String,
        /// Optional human user identifier.
        #[arg(long)]
        user_id: Option<String>,
        /// Read access token from the first line of stdin.
        #[arg(long)]
        token_stdin: bool,
    },
    /// Initialize a Hub project configuration file in the current directory.
    Init {
        /// Optional target directory.
        dir: Option<PathBuf>,
    },
    /// Connect this daemon to a Hub control plane.
    Connect {
        /// Hub origin URL.
        #[arg(long)]
        url: String,
        /// Read enrollment token from stdin.
        #[arg(long)]
        token_stdin: bool,
        /// Explicit permissions granted to the Hub relationship.
        #[arg(long = "perm")]
        permissions: Vec<String>,
    },
    /// Show the daemon's current Hub relationship status.
    Status,
    /// Disconnect this daemon from its Hub relationship.
    Disconnect {
        /// Force local disconnect if remote revocation is unreachable.
        #[arg(long)]
        force: bool,
    },
    /// Inspect or modify permissions granted to the Hub relationship.
    Permissions {
        /// Permissions action.
        #[command(subcommand)]
        command: HubPermissionsCommand,
    },
    /// List Hub projects (requires Hub control-plane API support).
    Projects {
        /// Optional Hub origin URL override.
        #[arg(long)]
        url: Option<String>,
    },
    /// Export a Hub project bundle (requires Hub control-plane API support).
    Export {
        /// Optional project path.
        path: Option<PathBuf>,
    },
    /// Deploy a project to Hub (requires Hub control-plane API support).
    Deploy {
        /// Optional project path.
        path: Option<PathBuf>,
    },
    /// Run a Hub project workflow (requires Hub control-plane API support).
    Run {
        /// Optional workflow name or ID.
        target: Option<String>,
    },
    /// Clear the human CLI credential from `$LYREL_HOME/hub-cli-auth.json`.
    Logout {
        /// Hub origin URL (clears all stored origins when omitted).
        #[arg(long)]
        url: Option<String>,
    },
}

/// Subcommands under `lyrel hub permissions`.
#[derive(Debug, Subcommand)]
pub enum HubPermissionsCommand {
    /// List effective permissions granted to the Hub relationship.
    List,
    /// Grant one permission to the Hub relationship.
    Grant {
        /// Daemon permission string (e.g. `hub.execute`).
        perm: String,
    },
    /// Revoke one permission from the Hub relationship.
    Revoke {
        /// Daemon permission string.
        perm: String,
    },
}

/// Dispatches `lyrel hub`.
pub fn cmd_hub(
    home: &Path,
    host: Option<&str>,
    command: &HubCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        HubCommand::Login {
            url,
            user_id,
            token_stdin,
        } => {
            let token = read_secret_line(*token_stdin, "Hub access token: ", out)?;
            let store = HubCliAuthStore::new(home.to_path_buf());
            let origin = store
                .set_credential(url, token, user_id.clone())
                .map_err(|err| CliError::from_daemon_code("INVALID_ARGS", err.to_string()))?;
            json!({ "ok": true, "origin": origin, "storedIn": store.file_path().to_string_lossy() })
        }
        HubCommand::Logout { url } => {
            let store = HubCliAuthStore::new(home.to_path_buf());
            if let Some(target) = url {
                let origin = normalize_hub_url(target)
                    .map_err(|err| CliError::usage("INVALID_ARGS", err.to_string()))?;
                let removed = store
                    .clear_credential(&origin)
                    .map_err(|err| CliError::runtime("STORAGE_ERROR", err.to_string()))?;
                json!({ "ok": true, "origin": origin, "removed": removed })
            } else {
                let origins = store
                    .list_origins()
                    .map_err(|err| CliError::runtime("STORAGE_ERROR", err.to_string()))?;
                let mut removed = Vec::new();
                for origin in origins {
                    if store.clear_credential(&origin).unwrap_or(false) {
                        removed.push(origin);
                    }
                }
                json!({ "ok": true, "removedOrigins": removed })
            }
        }
        HubCommand::Connect {
            url,
            token_stdin,
            permissions,
        } => {
            let token = read_secret_line(*token_stdin, "Hub enrollment token: ", out)?;
            let url = url.clone();
            let perms = permissions.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hub.management.daemon.connect.request",
                        obj_map(json!({
                            "hubUrl": url,
                            "token": token,
                            "permissions": perms,
                        })),
                        "hub.management.daemon.connect.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HubCommand::Status => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed(
                    "hub.management.daemon.get_status.request",
                    Map::new(),
                    "hub.management.daemon.get_status.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        HubCommand::Disconnect { force } => {
            let force = *force;
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hub.management.daemon.disconnect.request",
                        obj_map(json!({ "force": force })),
                        "hub.management.daemon.disconnect.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HubCommand::Permissions { command } => match command {
            HubPermissionsCommand::List => with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "hub.management.daemon.get_status.request",
                        Map::new(),
                        "hub.management.daemon.get_status.response",
                    )
                    .await?;
                rpc.close().await;
                let perms = resp["status"]["permissions"].clone();
                Ok(json!({ "ok": true, "permissions": perms, "status": resp["status"] }))
            })?,
            HubPermissionsCommand::Grant { perm } => {
                let perm = perm.clone();
                with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request_typed(
                            "hub.management.daemon.permissions.update.request",
                            obj_map(json!({ "grant": [perm], "revoke": [] })),
                            "hub.management.daemon.permissions.update.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?
            }
            HubPermissionsCommand::Revoke { perm } => {
                let perm = perm.clone();
                with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request_typed(
                            "hub.management.daemon.permissions.update.request",
                            obj_map(json!({ "grant": [], "revoke": [perm] })),
                            "hub.management.daemon.permissions.update.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?
            }
        },
        HubCommand::Init { dir: _ }
        | HubCommand::Projects { url: _ }
        | HubCommand::Export { path: _ }
        | HubCommand::Deploy { path: _ }
        | HubCommand::Run { target: _ } => {
            let store = HubCliAuthStore::new(home.to_path_buf());
            let origins = store.list_origins().unwrap_or_default();
            if origins.is_empty() {
                return Err(CliError::auth_denied(
                    "HUB_LOGIN_REQUIRED",
                    "no Hub CLI credential found; run `lyrel hub login --url <origin> --token-stdin` first",
                ));
            }
            return Err(CliError::runtime(
                "HUB_API_UNAVAILABLE",
                "remote Hub project control-plane API is not configured in this daemon build",
            ));
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(status) = p.get("status") {
            let state = status["state"].as_str().unwrap_or("unknown");
            format!("Hub state: {state}")
        } else if let Some(origin) = p.get("origin").and_then(Value::as_str) {
            format!("OK ({origin})")
        } else {
            p.to_string()
        }
    });
    Ok(())
}
