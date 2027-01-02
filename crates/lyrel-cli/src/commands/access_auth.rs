//! `lyrel access`, `lyrel auth`, and `lyrel permit` CLI subcommand handlers.

use std::path::Path;

use clap::Subcommand;
use serde_json::{Map, Value, json};

use crate::commands::{emit_payload, insert_opt_str, read_secret_line};
use crate::daemon_rpc_client::{check_wire_error, obj_map, with_daemon_rpc};
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// Subcommands under `lyrel access`.
#[derive(Debug, Subcommand)]
pub enum AccessCommand {
    /// Show daemon access policy and current caller account.
    Status,
    /// Enable protected access mode (`mode: "protected"`).
    Enable,
    /// Switch to open access mode (`mode: "open"`).
    Disable,
    /// Latch `relayRequiresAuth` on (one-way security tightening).
    RequireRelayInvites,
    /// Create a pairing/account invitation.
    Invite {
        /// Account label for a new account invitation.
        #[arg(long, conflicts_with = "account")]
        label: Option<String>,
        /// Existing account ID to invite into.
        #[arg(long, conflicts_with = "label")]
        account: Option<String>,
        /// Explicit permissions granted to a new account.
        #[arg(long = "perm")]
        permissions: Vec<String>,
        /// Invitation TTL in seconds (`1..=2592000`).
        #[arg(long)]
        ttl: Option<u64>,
    },
    /// List accounts and pending invitations.
    #[command(alias = "list")]
    Ls,
    /// Revoke an invitation, credential, or account.
    Revoke {
        /// Identifier (`inv_*`, `cred_*`, or account ID).
        id: String,
        /// Explicit target kind (`invitation`, `credential`, or `account`).
        #[arg(long)]
        kind: Option<String>,
    },
}

/// Dispatches `lyrel access`.
pub fn cmd_access(
    home: &Path,
    host: Option<&str>,
    command: &AccessCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        AccessCommand::Status => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed(
                    "access.status.get.request",
                    Map::new(),
                    "access.status.get.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::Enable => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed(
                    "access.policy.set.request",
                    obj_map(json!({ "mode": "protected" })),
                    "access.policy.set.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::Disable => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed(
                    "access.policy.set.request",
                    obj_map(json!({ "mode": "open" })),
                    "access.policy.set.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::RequireRelayInvites => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed(
                    "access.policy.set.request",
                    obj_map(json!({ "relayRequiresAuth": true })),
                    "access.policy.set.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::Invite {
            label,
            account,
            permissions,
            ttl,
        } => {
            let mut body = Map::new();
            if let Some(acc_id) = account {
                body.insert("targetKind".to_owned(), json!("existing_account"));
                body.insert("targetAccountId".to_owned(), json!(acc_id));
            } else {
                body.insert("targetKind".to_owned(), json!("new_account"));
                body.insert(
                    "targetLabel".to_owned(),
                    json!(label.as_deref().unwrap_or("Invited device")),
                );
                let perms = if permissions.is_empty() {
                    vec!["daemon.read".to_owned()]
                } else {
                    permissions.clone()
                };
                body.insert("targetPermissions".to_owned(), json!(perms));
            }
            if let Some(secs) = ttl {
                body.insert("expiresInMs".to_owned(), json!(secs.saturating_mul(1_000)));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "access.invitation.create.request",
                        body,
                        "access.invitation.create.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AccessCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let accounts = rpc
                .request_typed(
                    "access.accounts.list.request",
                    Map::new(),
                    "access.accounts.list.response",
                )
                .await?;
            let invitations = rpc
                .request_typed(
                    "access.invitation.list.request",
                    Map::new(),
                    "access.invitation.list.response",
                )
                .await?;
            rpc.close().await;
            Ok(json!({
                "ok": true,
                "accounts": accounts.get("accounts").cloned().unwrap_or_else(|| json!([])),
                "invitations": invitations.get("invitations").cloned().unwrap_or_else(|| json!([])),
            }))
        })?,
        AccessCommand::Revoke { id, kind } => {
            let resolved_kind = kind
                .as_deref()
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| {
                    if id.starts_with("inv_") {
                        "invitation".to_owned()
                    } else if id.starts_with("cred_") {
                        "credential".to_owned()
                    } else {
                        "account".to_owned()
                    }
                });
            let id = id.clone();
            match resolved_kind.as_str() {
                "invitation" => with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request_typed(
                            "access.invitation.revoke.request",
                            obj_map(json!({ "invitationId": id })),
                            "access.invitation.revoke.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?,
                "credential" => with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request_typed(
                            "access.credential.revoke.request",
                            obj_map(json!({ "credentialId": id })),
                            "access.credential.revoke.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?,
                "account" => with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request_typed(
                            "access.account.revoke.request",
                            obj_map(json!({ "accountId": id })),
                            "access.account.revoke.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?,
                other => {
                    return Err(CliError::usage(
                        "INVALID_ARGS",
                        format!(
                            "unknown revoke kind '{other}' (expected invitation, credential, or account)"
                        ),
                    ));
                }
            }
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(policy) = p.get("policy") {
            format!(
                "mode: {}, relayRequiresAuth: {}",
                policy["mode"].as_str().unwrap_or("unknown"),
                policy["relayRequiresAuth"].as_bool().unwrap_or(false)
            )
        } else if let Some(inv) = p.get("invitation") {
            format!(
                "Invitation: {}\nToken: {}",
                inv["id"].as_str().unwrap_or(""),
                p["token"].as_str().unwrap_or("")
            )
        } else if let Some(revoked) = p.get("revoked").and_then(Value::as_bool) {
            format!("Revoked: {revoked}")
        } else {
            p.to_string()
        }
    });
    Ok(())
}

/// Subcommands under `lyrel auth` (plugin authentication sources, not daemon pairing).
#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// List registered plugin authentication sources.
    #[command(alias = "list")]
    Ls,
    /// Start an interactive login flow for a plugin authentication source.
    Login {
        /// Plugin authentication source ID.
        source_id: String,
        /// Authentication method ID.
        #[arg(long)]
        method: String,
    },
    /// Start an authentication attempt for a plugin authentication source.
    Start {
        /// Plugin authentication source ID.
        source_id: String,
        /// Authentication method ID.
        #[arg(long)]
        method: String,
    },
    /// Inspect an active or recent authentication attempt.
    Observe {
        /// Authentication attempt ID.
        attempt_id: String,
    },
    /// Submit prompt input for a waiting authentication attempt.
    Input {
        /// Authentication attempt ID.
        attempt_id: String,
        /// Prompt ID returned by `start` or `observe`.
        #[arg(long)]
        prompt: String,
        /// Read input value from stdin (recommended for secrets).
        #[arg(long)]
        value_stdin: bool,
    },
    /// Cancel a running authentication attempt.
    Cancel {
        /// Authentication attempt ID.
        attempt_id: String,
    },
    /// Disconnect a plugin authentication source.
    Disconnect {
        /// Plugin authentication source ID.
        source_id: String,
    },
    /// Revoke credentials for a plugin authentication source.
    Revoke {
        /// Plugin authentication source ID.
        source_id: String,
    },
}

/// Dispatches `lyrel auth`.
pub fn cmd_auth(
    home: &Path,
    host: Option<&str>,
    command: &AuthCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        AuthCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed(
                    "authentication.list_sources.request",
                    Map::new(),
                    "authentication.list_sources.response",
                )
                .await?;
            check_wire_error(&resp)?;
            rpc.close().await;
            Ok(resp)
        })?,
        AuthCommand::Login { source_id, method } | AuthCommand::Start { source_id, method } => {
            let source_id = source_id.clone();
            let method = method.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let is_local = !rpc.is_remote;
                let resp = rpc
                    .request_typed(
                        "authentication.start.request",
                        obj_map(json!({
                            "sourceId": source_id,
                            "methodId": method,
                            "isLocalClient": is_local,
                        })),
                        "authentication.start.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Observe { attempt_id } => {
            let attempt_id = attempt_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "authentication.observe_attempt.request",
                        obj_map(json!({ "attemptId": attempt_id })),
                        "authentication.observe_attempt.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Input {
            attempt_id,
            prompt,
            value_stdin,
        } => {
            // Never log or echo the submitted authentication value.
            let value = read_secret_line(*value_stdin, "Auth input value: ", out)?;
            let attempt_id = attempt_id.clone();
            let prompt = prompt.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "authentication.input.request",
                        obj_map(json!({
                            "attemptId": attempt_id,
                            "promptId": prompt,
                            "value": value,
                        })),
                        "authentication.input.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Cancel { attempt_id } => {
            let attempt_id = attempt_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "authentication.cancel.request",
                        obj_map(json!({ "attemptId": attempt_id })),
                        "authentication.cancel.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Disconnect { source_id } => {
            let source_id = source_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "authentication.disconnect.request",
                        obj_map(json!({ "sourceId": source_id })),
                        "authentication.disconnect.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Revoke { source_id } => {
            let source_id = source_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "authentication.revoke.request",
                        obj_map(json!({ "sourceId": source_id })),
                        "authentication.revoke.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(sources) = p.get("sources").and_then(Value::as_array) {
            if sources.is_empty() {
                return "No plugin authentication sources".to_owned();
            }
            sources
                .iter()
                .map(|s| {
                    format!(
                        "{} [{}] {}",
                        s["id"].as_str().unwrap_or(""),
                        s["status"].as_str().unwrap_or(""),
                        s["label"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(att) = p.get("attempt") {
            format!(
                "Attempt {} [{}]",
                att["id"].as_str().unwrap_or(""),
                att["state"].as_str().unwrap_or("")
            )
        } else {
            "OK".to_owned()
        }
    });
    Ok(())
}

/// Subcommands under `lyrel permit`.
#[derive(Debug, Subcommand)]
pub enum PermitCommand {
    /// List pending permission requests across agents.
    #[command(alias = "list")]
    Ls {
        /// Optional agent ID filter.
        #[arg(long)]
        agent: Option<String>,
    },
    /// Allow a pending permission request.
    Allow {
        /// Target agent session ID.
        agent_id: String,
        /// Pending permission request ID.
        permission_id: String,
        /// Optional explicit option ID to select (defaults to `allow`).
        #[arg(long)]
        option: Option<String>,
        /// Optional response message.
        #[arg(long)]
        message: Option<String>,
    },
    /// Deny a pending permission request.
    Deny {
        /// Target agent session ID.
        agent_id: String,
        /// Pending permission request ID.
        permission_id: String,
        /// Optional explicit option ID to select.
        #[arg(long)]
        option: Option<String>,
        /// Optional denial message.
        #[arg(long)]
        message: Option<String>,
    },
}

/// Dispatches `lyrel permit`.
pub fn cmd_permit(
    home: &Path,
    host: Option<&str>,
    command: &PermitCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        PermitCommand::Ls { agent } => {
            let filter_agent = agent.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let agent_ids = if let Some(id) = filter_agent {
                    vec![id]
                } else {
                    let list = rpc
                        .request_typed("fetch_agents_request", Map::new(), "fetch_agents_response")
                        .await?;
                    list.get("entries")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| {
                                    e.get("id").and_then(Value::as_str).map(ToOwned::to_owned)
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                };
                let mut pending = Vec::new();
                for agent_id in agent_ids {
                    let detail = rpc
                        .request_typed(
                            "fetch_agent_request",
                            obj_map(json!({ "agentId": agent_id })),
                            "fetch_agent_response",
                        )
                        .await?;
                    if let Some(perms) = detail.get("pendingPermissions").and_then(Value::as_array)
                    {
                        for perm in perms {
                            pending.push(json!({
                                "agentId": agent_id,
                                "permission": perm,
                            }));
                        }
                    }
                }
                rpc.close().await;
                Ok(json!({ "ok": true, "pending": pending }))
            })?
        }
        PermitCommand::Allow {
            agent_id,
            permission_id,
            option,
            message,
        } => {
            let mut body = obj_map(json!({
                "agentId": agent_id,
                "permissionId": permission_id,
                "optionId": option.as_deref().unwrap_or("allow"),
                "cancelled": false,
            }));
            insert_opt_str(&mut body, "message", message.as_deref());
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "agent_permission_response",
                        body,
                        "agent_permission_resolved",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PermitCommand::Deny {
            agent_id,
            permission_id,
            option,
            message,
        } => {
            let mut body = obj_map(json!({
                "agentId": agent_id,
                "permissionId": permission_id,
                "cancelled": true,
            }));
            insert_opt_str(&mut body, "optionId", option.as_deref());
            insert_opt_str(&mut body, "message", message.as_deref());
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "agent_permission_response",
                        body,
                        "agent_permission_resolved",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(pending) = p.get("pending").and_then(Value::as_array) {
            if pending.is_empty() {
                return "No pending permissions".to_owned();
            }
            pending
                .iter()
                .map(|item| {
                    format!(
                        "{}: {}",
                        item["agentId"].as_str().unwrap_or(""),
                        item["permission"]["id"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            format!(
                "Resolved {} ({})",
                p["permissionId"].as_str().unwrap_or(""),
                p["agentId"].as_str().unwrap_or("")
            )
        }
    });
    Ok(())
}
