//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};

use super::{HostApi, host_id_from};
use crate::dto::access_pairing::*;
use crate::dto::hosts_hub::*;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::runtime::send_host_rpc;

impl HostApi {
    /// Reads the daemon's opt-in **Relay** configuration and live connection state
    /// (`lyrel.relay.status.get.request`; requires `access.manage`).
    pub(super) async fn get_relay_status_impl(
        this: Instance<Self>,
    ) -> Result<RelayStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.relay.status.get.request" }),
            true,
            10_000,
        )
        .await?;
        parse_relay_status_response(&resp)
    }

    /// Updates and atomically persists the daemon's opt-in **Relay** configuration
    /// (`lyrel.relay.config.update.request`; requires `access.manage`).
    ///
    /// Supports independent `useTls` (actual outbound WS) and `publicUseTls` (advertised offer).
    pub(super) async fn update_relay_config_impl(
        this: Instance<Self>,
        input: RelayConfigInputDto,
    ) -> Result<RelayStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "lyrel.relay.config.update.request",
            "enabled": input.enabled,
        });
        if let Some(ep) = input.endpoint {
            msg["endpoint"] = Value::String(ep);
        }
        if let Some(use_tls) = input.use_tls {
            msg["useTls"] = Value::Bool(use_tls);
        }
        if let Some(pub_tls) = input.public_use_tls {
            msg["publicUseTls"] = Value::Bool(pub_tls);
        }
        if let Some(route_id) = input.route_id {
            msg["routeId"] = Value::String(route_id);
        }
        if let Some(base_url) = input.pairing_base_url {
            msg["pairingBaseUrl"] = Value::String(base_url);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_relay_status_response(&resp)
    }

    /// Queries the host's access policy and the calling principal (`access.status.get.request`).
    pub(super) async fn access_status_get_impl(
        this: Instance<Self>,
    ) -> Result<AccessStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "access.status.get.request" }),
            true,
            10_000,
        )
        .await?;
        parse_access_status_response(&resp)
    }

    /// Updates the host's access policy (`access.policy.set.request`; requires `access.manage`).
    pub(super) async fn access_policy_set_impl(
        this: Instance<Self>,
        input: AccessPolicySetInputDto,
    ) -> Result<AccessPolicySetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.policy.set.request" });
        if let Some(mode) = input.mode {
            msg["mode"] = Value::String(mode);
        }
        if let Some(relay_auth) = input.relay_requires_auth {
            msg["relayRequiresAuth"] = Value::Bool(relay_auth);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_policy_set_response(&resp)
    }

    /// Lists active accounts and credentials (`access.accounts.list.request`).
    pub(super) async fn access_accounts_list_impl(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<AccessAccountsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.accounts.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_access_accounts_list_response(&resp)
    }

    /// Updates an account's label, explicit additive permissions, or metadata
    /// (`access.account.update.request`).
    pub(super) async fn access_account_update_impl(
        this: Instance<Self>,
        input: AccessAccountUpdateInputDto,
    ) -> Result<AccessAccountDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.account.update.request" });
        if let Some(aid) = input.account_id {
            msg["accountId"] = Value::String(aid);
        }
        if let Some(label) = input.label {
            msg["label"] = Value::String(label);
        }
        if let Some(perms) = input.permissions {
            msg["permissions"] = json!(perms);
        }
        if let Some(meta_json) = input.metadata_json {
            let meta: Value = serde_json::from_str(&meta_json).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid metadataJson: {err}"),
                    false,
                )
            })?;
            msg["metadata"] = meta;
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_account_update_response(&resp)
    }

    /// Revokes an account and immediately disconnects its active sessions and tunnels
    /// (`access.account.revoke.request`; requires `access.manage`).
    pub(super) async fn access_account_revoke_impl(
        this: Instance<Self>,
        account_id: String,
    ) -> Result<AccessAccountRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "access.account.revoke.request",
                "accountId": account_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_access_account_revoke_response(&resp)
    }

    /// Revokes an enrolled device credential and immediately disconnects its active sessions
    /// (`access.credential.revoke.request`).
    pub(super) async fn access_credential_revoke_impl(
        this: Instance<Self>,
        credential_id: String,
    ) -> Result<AccessCredentialRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "access.credential.revoke.request",
                "credentialId": credential_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_access_credential_revoke_response(&resp)
    }

    /// Creates a single-use **Pairing invitation** (`access.invitation.create.request`) and
    /// includes a self-contained SVG QR code data URL when a pairing link is available.
    pub(super) async fn access_invitation_create_impl(
        this: Instance<Self>,
        input: AccessInvitationCreateInputDto,
    ) -> Result<AccessInvitationCreateResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "access.invitation.create.request",
            "targetKind": input.target_kind,
        });
        if let Some(aid) = input.target_account_id {
            msg["targetAccountId"] = Value::String(aid);
        }
        if let Some(label) = input.target_label {
            msg["targetLabel"] = Value::String(label);
        }
        if let Some(perms) = input.target_permissions {
            msg["targetPermissions"] = json!(perms);
        }
        if let Some(ttl) = input.expires_in_ms {
            msg["expiresInMs"] = json!(ttl);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_invitation_create_response(&resp)
    }

    /// Lists active unconsumed **Pairing invitation** entries (`access.invitation.list.request`).
    pub(super) async fn access_invitation_list_impl(
        this: Instance<Self>,
    ) -> Result<AccessInvitationListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "access.invitation.list.request" }),
            true,
            10_000,
        )
        .await?;
        parse_access_invitation_list_response(&resp)
    }

    /// Revokes an active **Pairing invitation** (`access.invitation.revoke.request`).
    pub(super) async fn access_invitation_revoke_impl(
        this: Instance<Self>,
        invitation_id: String,
    ) -> Result<AccessInvitationRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "access.invitation.revoke.request",
                "invitationId": invitation_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_access_invitation_revoke_response(&resp)
    }

    /// Immediately evicts one live session or all sessions for an account
    /// (`access.session.evict.request`).
    pub(super) async fn access_session_evict_impl(
        this: Instance<Self>,
        input: AccessSessionEvictInputDto,
    ) -> Result<AccessSessionEvictResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.session.evict.request" });
        if let Some(sid) = input.session_id {
            msg["sessionId"] = Value::String(sid);
        }
        if let Some(aid) = input.account_id {
            msg["accountId"] = Value::String(aid);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_session_evict_response(&resp)
    }

    /// Restricts or clears the project/workspace/path scope for an active session
    /// (`access.session.set_scope.request`).
    pub(super) async fn access_session_set_scope_impl(
        this: Instance<Self>,
        input: AccessSessionScopeInputDto,
    ) -> Result<AccessSessionSetScopeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "access.session.set_scope.request",
            "sessionId": input.session_id,
        });
        if input.clear == Some(true) {
            msg["scope"] = Value::Null;
        } else {
            let mut scope = json!({});
            if let Some(pids) = input.project_ids {
                scope["projectIds"] = json!(pids);
            }
            if let Some(wids) = input.workspace_ids {
                scope["workspaceIds"] = json!(wids);
            }
            if let Some(prefixes) = input.path_prefixes {
                scope["pathPrefixes"] = json!(prefixes);
            }
            msg["scope"] = scope;
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_session_set_scope_response(&resp)
    }

    /// Lists the daemon's **Connected host** directory (`hosts.list.request`).
    pub(super) async fn hosts_list_impl(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<ConnectedHostDirectoryDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "hosts.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_hosts_list_response(&resp)
    }

    /// Registers a new remote **Connected host** on the daemon (`hosts.add.request`).
    pub(super) async fn hosts_add_impl(
        this: Instance<Self>,
        input: ConnectedHostAddInputDto,
    ) -> Result<ConnectedHostSummaryDto, String> {
        let host_id = host_id_from(&this)?;
        let mut body = json!({
            "connection": input.connection,
        });
        if let Some(label) = input.label {
            body["label"] = Value::String(label);
        }
        if let Some(sk) = input.source_key {
            body["sourceKey"] = Value::String(sk);
        }
        if let Some(meta_json) = input.metadata_json {
            let meta: Value = serde_json::from_str(&meta_json).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid metadataJson: {err}"),
                    false,
                )
            })?;
            body["metadata"] = meta;
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hosts.add.request",
                "input": body,
            }),
            false,
            15_000,
        )
        .await?;
        parse_hosts_single_response(&resp)
    }

    /// Updates an existing **Connected host** registration, optionally confirming
    /// `replaceIdentity: true` to replace a pinned remote daemon identity (`hosts.update.request`).
    pub(super) async fn hosts_update_impl(
        this: Instance<Self>,
        input: ConnectedHostUpdateInputDto,
    ) -> Result<ConnectedHostSummaryDto, String> {
        let host_id = host_id_from(&this)?;
        let mut patch = json!({});
        if input.clear_label == Some(true) {
            patch["label"] = Value::Null;
        } else if let Some(label) = input.label {
            patch["label"] = Value::String(label);
        }
        if let Some(enabled) = input.enabled {
            patch["enabled"] = Value::Bool(enabled);
        }
        if let Some(connection) = input.connection {
            patch["connection"] = Value::String(connection);
        }
        if let Some(replace) = input.replace_identity {
            patch["replaceIdentity"] = Value::Bool(replace);
        }
        if let Some(meta_json) = input.metadata_json {
            let meta: Value = serde_json::from_str(&meta_json).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid metadataJson: {err}"),
                    false,
                )
            })?;
            patch["metadata"] = meta;
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hosts.update.request",
                "registrationId": input.registration_id,
                "patch": patch,
            }),
            false,
            15_000,
        )
        .await?;
        parse_hosts_single_response(&resp)
    }

    /// Removes a **Connected host** registration (`hosts.remove.request`).
    pub(super) async fn hosts_remove_impl(
        this: Instance<Self>,
        registration_id: String,
    ) -> Result<ConnectedHostRemoveResultDto, String> {
        let host_id = host_id_from(&this)?;
        let _ = send_host_rpc(
            &host_id,
            json!({
                "type": "hosts.remove.request",
                "registrationId": registration_id,
            }),
            false,
            10_000,
        )
        .await?;
        Ok(ConnectedHostRemoveResultDto {
            registration_id,
            removed: true,
        })
    }

    /// Queries the daemon's outbound **Hub** relationship status
    /// (`hub.management.daemon.get_status.request`).
    pub(super) async fn hub_get_status_impl(this: Instance<Self>) -> Result<HubStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "hub.management.daemon.get_status.request" }),
            true,
            10_000,
        )
        .await?;
        parse_hub_status_response(&resp)
    }

    /// Initiates a pure-outbound **Hub** relationship (`hub.management.daemon.connect.request`).
    pub(super) async fn hub_connect_impl(
        this: Instance<Self>,
        input: HubConnectInputDto,
    ) -> Result<HubStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hub.management.daemon.connect.request",
                "hubUrl": input.hub_url,
                "token": input.token,
                "permissions": input.permissions.unwrap_or_default(),
            }),
            false,
            20_000,
        )
        .await?;
        parse_hub_status_response(&resp)
    }

    /// Disconnects the daemon's outbound **Hub** relationship
    /// (`hub.management.daemon.disconnect.request`).
    pub(super) async fn hub_disconnect_impl(
        this: Instance<Self>,
        force: Option<bool>,
    ) -> Result<HubDisconnectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "hub.management.daemon.disconnect.request" });
        if let Some(f) = force {
            msg["force"] = Value::Bool(f);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_hub_disconnect_response(&resp)
    }

    /// Explicitly grants or revokes **Hub** permissions (such as `"hub.execute"`)
    /// (`hub.management.daemon.permissions.update.request`).
    pub(super) async fn hub_update_permissions_impl(
        this: Instance<Self>,
        input: HubPermissionsUpdateInputDto,
    ) -> Result<HubStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hub.management.daemon.permissions.update.request",
                "grant": input.grant,
                "revoke": input.revoke,
            }),
            false,
            15_000,
        )
        .await?;
        parse_hub_status_response(&resp)
    }

    /// Validates declarative YAML triggers under `<projectRoot>/.lyrel/triggers/` (falling back
    /// to `.paseo/triggers/`) via `lyrel-workflows` (`lyrel.triggers.validate.request`).
    pub(super) async fn validate_project_triggers_impl(
        this: Instance<Self>,
        project_root: String,
    ) -> Result<ProjectTriggersValidationDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.triggers.validate.request",
                "projectRoot": project_root,
            }),
            true,
            15_000,
        )
        .await?;
        parse_triggers_validate_response(&resp)
    }

    /// Issues a one-time, short-lived ticket for the binary `network-tunnel` WebSocket endpoint
    /// (`network.tunnel.create_ticket.request`).
    pub(super) async fn network_tunnel_create_ticket_impl(
        this: Instance<Self>,
    ) -> Result<NetworkTunnelTicketDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "network.tunnel.create_ticket.request" }),
            false,
            10_000,
        )
        .await?;
        parse_network_tunnel_ticket_response(&resp)
    }
}
