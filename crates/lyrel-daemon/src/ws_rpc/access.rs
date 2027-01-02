//! Session RPC dispatcher for the `Access` domain (`14` inbound / `15` outbound).
//!
//! All requests arrive here only after passing [`AuthorizationService::check_inbound`] on the
//! strongly-typed [`InboundOperation`] enum in `ws_transport.rs`. Fine-grained self-vs-manager
//! checks reuse [`SessionAuthorization`] against [`DaemonPermission::AccessManage`]. Every
//! revocation or policy tightening evicts matching active sessions immediately and publishes a
//! strongly-typed [`RevocationEvent`] on [`RevocationBus`].

use std::sync::Arc;

use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::invite_links::{InviteLinks, compose_invite_links};
use lyrel_protocol::session::access::{AccessInbound, AccessOutbound};
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::access::{
    AccessError, AccessMode, InvitationTarget, SessionScope, UpsertExternalAccountInput,
};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::context::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::revocation::RevocationEvent;
use lyrel_plugin_sdk::hooks::PluginHookName;

const DEFAULT_INVITATION_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_INVITATION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

pub use crate::access::AccessCallerContext;

/// Dispatches all 14 inbound `Access` Session RPCs.
#[allow(clippy::too_many_arguments)]
pub async fn handle_access_message(
    msg: AccessInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    caller: &AccessCallerContext,
    authz: &SessionAuthorization,
    session_cancel: &CancellationToken,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let can_manage =
        authz.allows_permission_for(DaemonPermission::AccessManage, &ResourceTarget::Global);
    let wire_tag = msg.wire_type();

    // Defense-in-depth: a Hub session may never mutate access control or permissions.
    if caller.is_hub_session && is_mutating_access_request(&msg) {
        let request_id = access_request_id(&msg);
        send_rpc_error_pub(
            sender,
            request_id,
            Some(wire_tag),
            "permission_denied",
            "Hub session cannot modify access control or permissions",
        );
        return;
    }

    match msg {
        AccessInbound::StatusGetRequest(req) => {
            let policy = match state.access.get_policy_info() {
                Ok(p) => p,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                    return;
                }
            };
            let avatar_revision = state
                .access
                .get_account_entry(&caller.account_id)
                .ok()
                .flatten()
                .and_then(|e| e.avatar_revision);
            let service = state
                .access
                .get_account_entry(&caller.account_id)
                .ok()
                .flatten()
                .is_some_and(|e| e.service);
            let resp = AccessOutbound::StatusGetResponse {
                payload: json!({
                    "requestId": req.request_id,
                    "policy": policy,
                    "currentAccount": {
                        "id": caller.account_id,
                        "service": service,
                        "label": caller.account_label,
                        "avatarRevision": avatar_revision,
                        "permissions": authz.list_permissions(),
                    }
                }),
            };
            send_session_json_pub(sender, &resp);
        }
        AccessInbound::PolicySetRequest(req) => {
            let parsed_mode = match req.mode.as_deref() {
                None => None,
                Some("open") => Some(AccessMode::Open),
                Some("protected") => Some(AccessMode::Protected),
                Some(_) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_policy",
                        "Access mode must be 'open' or 'protected'",
                    );
                    return;
                }
            };
            if let Err(err) = state
                .plugins
                .hooks()
                .run_blocking(
                    PluginHookName::AccessPolicyBefore,
                    json!({
                        "accountId": caller.account_id,
                        "mode": parsed_mode.map(|m| m.as_str()),
                        "relayRequiresAuth": req.relay_requires_auth,
                    }),
                    None,
                )
                .await
            {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                );
                return;
            }
            let applied = match state
                .access
                .set_policy_with_info(parsed_mode, req.relay_requires_auth)
            {
                Ok(a) => a,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                    return;
                }
            };
            let mut disconnected = 0usize;
            if !applied.previous.relay_requires_auth && applied.current.relay_requires_auth {
                disconnected += state.active_sessions.evict_unprotected_relay();
                state
                    .revocation
                    .publish(RevocationEvent::UnprotectedRelayRevoked {
                        reason: "Relay authentication is now required".to_owned(),
                    });
            }
            let resp = AccessOutbound::PolicySetResponse {
                payload: json!({
                    "requestId": req.request_id,
                    "policy": applied.current,
                    "enrolledCredentialId": caller.credential_id,
                    "disconnectedSessionCount": disconnected,
                }),
            };
            send_session_json_pub(sender, &resp);
        }
        AccessInbound::AccountsListRequest(req) => {
            let snapshot = match state.access.list_accounts(&caller.account_id, can_manage) {
                Ok(s) => s,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                    return;
                }
            };
            if !req.observe.unwrap_or(false) {
                let mut payload = serde_json::to_value(&snapshot).unwrap_or_default();
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req.request_id));
                }
                send_session_json_pub(sender, &AccessOutbound::AccountsListResponse { payload });
                return;
            }

            if ownership == SubscriptionOwnership::Modern && client_subscription_id.is_some() {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "invalid_subscription_id",
                    "Subscription IDs are assigned by the host in Modern mode",
                );
                return;
            }
            let Ok(ctx) =
                state
                    .delivery
                    .request_context(source_id, Some(req.request_id.clone()), None)
            else {
                return;
            };
            let requested = if ownership == SubscriptionOwnership::Legacy {
                client_subscription_id.as_deref()
            } else {
                None
            };
            let sub_cancel = CancellationToken::new();
            let sub_cancel_release = sub_cancel.clone();
            let sub = match state.delivery.begin_subscription(
                &ctx,
                "access.accounts",
                requested,
                Some("access.accounts"),
                Arc::new(|| true),
                Arc::new(move || sub_cancel_release.cancel()),
            ) {
                Ok(s) => s,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_subscription_id",
                        &err.to_string(),
                    );
                    return;
                }
            };
            let sub_id = sub.response_id().to_owned();
            let mut rx = state.access.subscribe_changes();
            let fwd_state = Arc::clone(state);
            let fwd_sender = sender.clone();
            let fwd_sub_id = sub_id.clone();
            let fwd_caller_account = caller.account_id.clone();
            let fwd_session_cancel = session_cancel.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = fwd_session_cancel.cancelled() => break,
                        _ = sub_cancel.cancelled() => break,
                        evt = rx.recv() => {
                            match evt {
                                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
                                    if let Ok(next_snap) = fwd_state.access.list_accounts(&fwd_caller_account, can_manage) {
                                        let mut payload = serde_json::to_value(&next_snap).unwrap_or_default();
                                        if let Some(obj) = payload.as_object_mut() {
                                            obj.insert("subscriptionId".to_owned(), json!(fwd_sub_id));
                                        }
                                        send_session_json_pub(
                                            &fwd_sender,
                                            &AccessOutbound::AccountsChanged { payload },
                                        );
                                    }
                                }
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            });

            let mut payload = serde_json::to_value(&snapshot).unwrap_or_default();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("requestId".to_owned(), json!(req.request_id));
                obj.insert("subscriptionId".to_owned(), json!(sub_id));
            }
            send_session_json_pub(sender, &AccessOutbound::AccountsListResponse { payload });
        }
        AccessInbound::AccountUpdateRequest(req) => {
            let target_id = req
                .account_id
                .as_deref()
                .unwrap_or(caller.account_id.as_str());
            let editing_other = target_id != caller.account_id;
            if (editing_other || req.permissions.is_some() || req.metadata.is_some()) && !can_manage
            {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "permission_denied",
                    "access.manage permission is required to modify permissions, metadata, or other accounts",
                );
                return;
            }
            let parsed_perms = match req.permissions.as_deref() {
                None => None,
                Some(raw) => match parse_explicit_permissions(raw) {
                    Ok(p) => Some(p),
                    Err(err) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                },
            };
            let metadata_patch = match parse_metadata_patch(req.metadata.as_ref()) {
                Ok(m) => m,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                    return;
                }
            };
            match state.access.update_account(
                target_id,
                req.label.as_deref(),
                parsed_perms.as_deref(),
                metadata_patch.as_ref(),
            ) {
                Ok(account) => {
                    send_session_json_pub(
                        sender,
                        &AccessOutbound::AccountUpdateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "account": account,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        AccessInbound::AccountAvatarSetRequest(req) => {
            let target_id = req
                .account_id
                .as_deref()
                .unwrap_or(caller.account_id.as_str());
            if target_id != caller.account_id && !can_manage {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "permission_denied",
                    "access.manage permission is required to change another account's avatar",
                );
                return;
            }
            match state.access.set_account_avatar(target_id, &req.source) {
                Ok(avatar_revision) => {
                    send_session_json_pub(
                        sender,
                        &AccessOutbound::AccountAvatarSetResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "accountId": target_id,
                                "avatarRevision": avatar_revision,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        AccessInbound::AccountAvatarGetRequest(req) => {
            match state.access.get_account_avatar(&req.account_id) {
                Ok(snap) => {
                    let mut payload = serde_json::to_value(&snap).unwrap_or_default();
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("requestId".to_owned(), json!(req.request_id));
                    }
                    send_session_json_pub(
                        sender,
                        &AccessOutbound::AccountAvatarGetResponse { payload },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        AccessInbound::AccountRevokeRequest(req) => {
            match state.access.revoke_account_checked(&req.account_id) {
                Ok(revoked) => {
                    let _ = state.active_sessions.evict_by_account(&req.account_id);
                    state.revocation.publish(RevocationEvent::PrincipalRevoked {
                        principal_id: req.account_id.clone(),
                        reason: "Account revoked".to_owned(),
                    });
                    send_session_json_pub(
                        sender,
                        &AccessOutbound::AccountRevokeResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "accountId": req.account_id,
                                "revoked": revoked,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        AccessInbound::AccountUpsertExternalRequest(req) => {
            let permissions = match parse_explicit_permissions(&req.permissions) {
                Ok(p) => p,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                    return;
                }
            };
            let metadata = match parse_metadata_patch(req.metadata.as_ref()) {
                Ok(m) => m,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                    return;
                }
            };
            let input = UpsertExternalAccountInput {
                provider: req.provider,
                subject: req.subject,
                label: req.label,
                service: req.service.unwrap_or(false),
                permissions,
                metadata,
                allow_reactivate: req.allow_reactivate.unwrap_or(false),
            };
            match state.access.upsert_external_account(input) {
                Ok(account) => {
                    send_session_json_pub(
                        sender,
                        &AccessOutbound::AccountUpsertExternalResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "account": account,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        AccessInbound::CredentialRevokeRequest(req) => {
            if !can_manage {
                let owner = state.access.credential_owner_account(&req.credential_id);
                match owner {
                    Ok(Some(owner_id)) if owner_id == caller.account_id => {}
                    Ok(Some(_)) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            "permission_denied",
                            "access.manage permission is required to revoke another account's credential",
                        );
                        return;
                    }
                    Ok(None) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            "not_found",
                            &format!("credential {}", req.credential_id),
                        );
                        return;
                    }
                    Err(err) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                }
            }
            match state.access.revoke_credential_checked(&req.credential_id) {
                Ok((revoked, owner_id)) => {
                    let _ = state
                        .active_sessions
                        .evict_by_credential(&req.credential_id);
                    state
                        .revocation
                        .publish(RevocationEvent::CredentialRevoked {
                            credential_id: req.credential_id.clone(),
                            principal_id: Some(owner_id),
                            reason: "Device credential revoked".to_owned(),
                        });
                    send_session_json_pub(
                        sender,
                        &AccessOutbound::CredentialRevokeResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "credentialId": req.credential_id,
                                "revoked": revoked,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        AccessInbound::InvitationCreateRequest(req) => {
            let ttl_ms = match req.expires_in_ms {
                None => DEFAULT_INVITATION_TTL_MS,
                Some(raw) if raw == 0 || raw > MAX_INVITATION_TTL_MS as u64 => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_invitation",
                        "expiresInMs must be between 1 and 30 days",
                    );
                    return;
                }
                Some(raw) => raw as i64,
            };
            let caller_perms = authz.list_permissions();
            let (target, summary_account_id, summary_label, summary_perms) = match req
                .target_kind
                .as_str()
            {
                "existing_account" => {
                    let Some(acc_id) = req
                        .target_account_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            "invalid_invitation",
                            "targetAccountId is required for existing_account invitations",
                        );
                        return;
                    };
                    let existing = match state.access.get_account_entry(acc_id) {
                        Ok(Some(e)) => e,
                        Ok(None) => {
                            send_rpc_error_pub(
                                sender,
                                &req.request_id,
                                Some(wire_tag),
                                "not_found",
                                &format!("account {acc_id}"),
                            );
                            return;
                        }
                        Err(err) => {
                            send_rpc_error_pub(
                                sender,
                                &req.request_id,
                                Some(wire_tag),
                                err.code(),
                                &err.to_string(),
                            );
                            return;
                        }
                    };
                    let target_perms = existing.permissions.unwrap_or_default();
                    if !state
                        .access
                        .caller_can_grant_permissions(&caller_perms, &target_perms)
                    {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            "permission_denied",
                            "Cannot invite to an account holding permissions the issuer does not have",
                        );
                        return;
                    }
                    (
                        InvitationTarget::ExistingAccount {
                            account_id: acc_id.to_owned(),
                        },
                        Some(acc_id.to_owned()),
                        None,
                        None,
                    )
                }
                "new_account" => {
                    let Some(label) = req
                        .target_label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                    else {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            "invalid_invitation",
                            "targetLabel (1..=128 chars) is required for new_account invitations",
                        );
                        return;
                    };
                    let raw_perms = req.target_permissions.as_deref().unwrap_or(&[]);
                    let perms = match parse_explicit_permissions(raw_perms) {
                        Ok(p) => p,
                        Err(err) => {
                            send_rpc_error_pub(
                                sender,
                                &req.request_id,
                                Some(wire_tag),
                                err.code(),
                                &err.to_string(),
                            );
                            return;
                        }
                    };
                    if !state
                        .access
                        .caller_can_grant_permissions(&caller_perms, &perms)
                    {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            "permission_denied",
                            "Cannot grant permissions the issuer does not hold",
                        );
                        return;
                    }
                    (
                        InvitationTarget::NewAccount {
                            label: label.to_owned(),
                            permissions: perms.clone(),
                        },
                        None,
                        Some(label.to_owned()),
                        Some(perms),
                    )
                }
                _ => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_invitation",
                        "targetKind must be 'existing_account' or 'new_account'",
                    );
                    return;
                }
            };

            if let Err(err) = state
                .plugins
                .hooks()
                .run_blocking(
                    PluginHookName::AccessInvitationBefore,
                    json!({
                        "action": "create",
                        "accountId": caller.account_id,
                        "targetKind": req.target_kind,
                        "ttlMs": ttl_ms,
                    }),
                    None,
                )
                .await
            {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                );
                return;
            }
            let expires_at = Utc::now() + ChronoDuration::milliseconds(ttl_ms);
            let created =
                match state
                    .access
                    .create_invitation(target, expires_at, &caller.account_id)
                {
                    Ok(c) => c,
                    Err(err) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                };
            let relay_pairing_url = state.relay_pairing_url();
            let direct_endpoint = state.advertised_direct_endpoint();
            let links: InviteLinks = match compose_invite_links(
                &created.token,
                relay_pairing_url.as_deref(),
                direct_endpoint.as_ref(),
            ) {
                Ok(l) => l,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_invitation",
                        &format!("Failed to compose invite links: {err}"),
                    );
                    return;
                }
            };

            let now_str = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            send_session_json_pub(
                sender,
                &AccessOutbound::InvitationCreateResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "invitation": {
                            "id": created.id,
                            "targetKind": req.target_kind,
                            "targetAccountId": summary_account_id,
                            "targetLabel": summary_label,
                            "targetPermissions": summary_perms,
                            "expiresAt": created.expires_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                            "createdByAccountId": caller.account_id,
                            "createdAt": now_str,
                        },
                        "token": created.token,
                        "links": links,
                    }),
                },
            );
        }
        AccessInbound::InvitationListRequest(req) => match state.access.list_invitations() {
            Ok(invitations) => {
                send_session_json_pub(
                    sender,
                    &AccessOutbound::InvitationListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "invitations": invitations,
                        }),
                    },
                );
            }
            Err(err) => {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    err.code(),
                    &err.to_string(),
                );
            }
        },
        AccessInbound::InvitationRevokeRequest(req) => {
            if let Err(err) = state
                .plugins
                .hooks()
                .run_blocking(
                    PluginHookName::AccessInvitationBefore,
                    json!({
                        "action": "revoke",
                        "accountId": caller.account_id,
                        "invitationId": req.invitation_id,
                    }),
                    None,
                )
                .await
            {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                );
                return;
            }
            match state.access.revoke_invitation_checked(&req.invitation_id) {
                Ok(revoked) => {
                    send_session_json_pub(
                        sender,
                        &AccessOutbound::InvitationRevokeResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "invitationId": req.invitation_id,
                                "revoked": revoked,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        AccessInbound::SessionEvictRequest(req) => {
            let evicted = match (
                req.session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                req.account_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) {
                (Some(session_id), None) => {
                    let owner_id = state.active_sessions.session_account_id(session_id);
                    let count = state.active_sessions.evict_by_session_id(session_id);
                    state.revocation.publish(RevocationEvent::SessionEvicted {
                        session_id: session_id.to_owned(),
                        principal_id: owner_id,
                        reason: "Session evicted".to_owned(),
                    });
                    count
                }
                (None, Some(account_id)) => {
                    let count = state.active_sessions.evict_by_account(account_id);
                    state.revocation.publish(RevocationEvent::PrincipalRevoked {
                        principal_id: account_id.to_owned(),
                        reason: "Account sessions evicted".to_owned(),
                    });
                    count
                }
                _ => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_request",
                        "Provide exactly one of sessionId or accountId",
                    );
                    return;
                }
            };
            send_session_json_pub(
                sender,
                &AccessOutbound::SessionEvictResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "evicted": evicted,
                    }),
                },
            );
        }
        AccessInbound::SessionSetScopeRequest(req) => {
            let parsed_scope = match req.scope {
                None => None,
                Some(raw) => match parse_session_scope(raw) {
                    Ok(scope) => Some(scope),
                    Err(err) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(wire_tag),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                },
            };
            let updated = state
                .active_sessions
                .set_session_scope(&req.session_id, parsed_scope.clone());
            send_session_json_pub(
                sender,
                &AccessOutbound::SessionSetScopeResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "sessionId": req.session_id,
                        "updated": updated,
                        "scope": parsed_scope,
                    }),
                },
            );
        }
    }
}

fn parse_explicit_permissions(raw: &[String]) -> Result<Vec<DaemonPermission>, AccessError> {
    if raw.is_empty() || raw.len() > 32 {
        return Err(AccessError::coded(
            "invalid_permissions",
            "Permissions list must contain between 1 and 32 explicit grants",
        ));
    }
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let perm: DaemonPermission = serde_json::from_value(Value::String(item.clone()))
            .map_err(|_| {
                AccessError::coded(
                    "invalid_permissions",
                    format!("Unknown permission '{item}'; pass explicit daemon permissions instead of role names"),
                )
            })?;
        if !out.contains(&perm) {
            out.push(perm);
        }
    }
    Ok(out)
}

fn parse_metadata_patch(raw: Option<&Value>) -> Result<Option<Map<String, Value>>, AccessError> {
    match raw {
        None => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map.clone())),
        Some(_) => Err(AccessError::coded(
            "invalid_metadata",
            "metadata must be a JSON object",
        )),
    }
}

fn parse_session_scope(raw: Value) -> Result<SessionScope, AccessError> {
    let scope: SessionScope = serde_json::from_value(raw).map_err(|err| {
        AccessError::coded("invalid_scope", format!("Invalid session scope: {err}"))
    })?;
    for (field, values) in [
        ("projectIds", scope.project_ids.as_deref()),
        ("workspaceIds", scope.workspace_ids.as_deref()),
        ("pathPrefixes", scope.path_prefixes.as_deref()),
    ] {
        if let Some(items) = values
            && items.iter().any(|s| s.trim().is_empty())
        {
            return Err(AccessError::coded(
                "invalid_scope",
                format!("{field} entries must be non-empty strings"),
            ));
        }
    }
    Ok(scope)
}

fn is_mutating_access_request(msg: &AccessInbound) -> bool {
    matches!(
        msg,
        AccessInbound::PolicySetRequest(_)
            | AccessInbound::AccountUpdateRequest(_)
            | AccessInbound::AccountAvatarSetRequest(_)
            | AccessInbound::AccountRevokeRequest(_)
            | AccessInbound::AccountUpsertExternalRequest(_)
            | AccessInbound::CredentialRevokeRequest(_)
            | AccessInbound::InvitationCreateRequest(_)
            | AccessInbound::InvitationRevokeRequest(_)
            | AccessInbound::SessionEvictRequest(_)
            | AccessInbound::SessionSetScopeRequest(_)
    )
}

fn access_request_id(msg: &AccessInbound) -> &str {
    match msg {
        AccessInbound::StatusGetRequest(r) => &r.request_id,
        AccessInbound::PolicySetRequest(r) => &r.request_id,
        AccessInbound::AccountsListRequest(r) => &r.request_id,
        AccessInbound::AccountUpdateRequest(r) => &r.request_id,
        AccessInbound::AccountAvatarSetRequest(r) => &r.request_id,
        AccessInbound::AccountAvatarGetRequest(r) => &r.request_id,
        AccessInbound::AccountRevokeRequest(r) => &r.request_id,
        AccessInbound::AccountUpsertExternalRequest(r) => &r.request_id,
        AccessInbound::CredentialRevokeRequest(r) => &r.request_id,
        AccessInbound::InvitationCreateRequest(r) => &r.request_id,
        AccessInbound::InvitationListRequest(r) => &r.request_id,
        AccessInbound::InvitationRevokeRequest(r) => &r.request_id,
        AccessInbound::SessionEvictRequest(r) => &r.request_id,
        AccessInbound::SessionSetScopeRequest(r) => &r.request_id,
    }
}

/// Checks and dispatches `lyrel.relay.*` extension tags before standard protocol decoding.
///
/// Requires `DaemonPermission::AccessManage` because outbound relay configuration controls
/// remote exposure and pairing offer publication.
pub fn try_handle_lyrel_relay_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.relay.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    if !authz.allows_permission_for(DaemonPermission::AccessManage, &ResourceTarget::Global) {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "access.manage permission is required for relay configuration",
        );
        return true;
    }
    let relay = match state.relay_controller() {
        Ok(ctrl) => ctrl,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "relay_error",
                &err.to_string(),
            );
            return true;
        }
    };

    match tag {
        "lyrel.relay.status.get.request" => {
            let status = relay.status();
            send_session_json_pub(
                sender,
                &serde_json::json!({
                    "type": "lyrel.relay.status.get.response",
                    "payload": {
                        "requestId": request_id,
                        "status": status,
                    }
                }),
            );
        }
        "lyrel.relay.config.update.request" => {
            let Some(enabled) = raw_json.get("enabled").and_then(Value::as_bool) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_config",
                    "enabled boolean is required",
                );
                return true;
            };
            let mut next = relay.config();
            if let Some(ep) = raw_json.get("endpoint").and_then(Value::as_str) {
                next.endpoint = ep.trim().to_owned();
            }
            if let Some(use_tls) = raw_json.get("useTls").and_then(Value::as_bool) {
                next.use_tls = use_tls;
            }
            if let Some(public_use_tls) = raw_json.get("publicUseTls").and_then(Value::as_bool) {
                next.public_use_tls = public_use_tls;
            }
            if let Some(route_val) = raw_json.get("routeId") {
                next.route_id = route_val
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }
            if let Some(base_val) = raw_json.get("pairingBaseUrl") {
                next.pairing_base_url = base_val
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }

            let result = if enabled {
                relay.enable(next)
            } else {
                relay.save_disabled_config(next)
            };
            match result {
                Ok(status) => send_session_json_pub(
                    sender,
                    &serde_json::json!({
                        "type": "lyrel.relay.config.update.response",
                        "payload": {
                            "requestId": request_id,
                            "status": status,
                        }
                    }),
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_config",
                    &err.to_string(),
                ),
            }
        }
        _ => send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "unknown_message",
            "Unknown lyrel.relay operation",
        ),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{
        AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
    };
    use crate::authorization::PermissionPreset;
    use crate::database::DaemonDatabase;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
    use axum::extract::ws::Message as WsMessage;
    use lyrel_protocol::session::access::{
        AccessAccountAvatarSetRequest, AccessAccountRevokeRequest, AccessAccountUpdateRequest,
        AccessAccountUpsertExternalRequest, AccessCredentialRevokeRequest,
        AccessInvitationCreateRequest, AccessInvitationRevokeRequest, AccessPolicySetRequest,
        AccessSessionEvictRequest, AccessSessionSetScopeRequest, AccessStatusGetRequest,
    };
    use tempfile::TempDir;
    use tokio::sync::mpsc;

    fn test_state(home: &TempDir) -> Arc<SharedDaemonState> {
        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
        let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_hub_deny".to_owned(),
            keypair,
            limiter,
            Arc::new(NoopSignInPluginHook),
        ));
        Arc::new(
            SharedDaemonState::initialize(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
            )
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn hub_session_is_hard_denied_on_all_mutating_access_rpcs() {
        let home = TempDir::new().unwrap();
        let state = test_state(&home);
        let caller = AccessCallerContext {
            account_id: "hub:dm_test".to_owned(),
            account_label: "Hub".to_owned(),
            session_id: "sess_hub_1".to_owned(),
            credential_id: None,
            is_hub_session: true,
        };
        // Even if authz somehow held owner permissions, Hub defense-in-depth must deny mutations.
        let authz = SessionAuthorization::from_permissions(PermissionPreset::Owner.expand());
        let cancel = CancellationToken::new();

        let mutating_requests = vec![
            AccessInbound::PolicySetRequest(AccessPolicySetRequest {
                request_id: "m1".to_owned(),
                mode: Some("open".to_owned()),
                relay_requires_auth: Some(false),
            }),
            AccessInbound::AccountUpdateRequest(AccessAccountUpdateRequest {
                request_id: "m2".to_owned(),
                account_id: Some("owner".to_owned()),
                label: Some("hacked".to_owned()),
                permissions: None,
                metadata: None,
            }),
            AccessInbound::AccountAvatarSetRequest(AccessAccountAvatarSetRequest {
                request_id: "m3".to_owned(),
                account_id: None,
                source: json!({}),
            }),
            AccessInbound::AccountRevokeRequest(AccessAccountRevokeRequest {
                request_id: "m4".to_owned(),
                account_id: "owner".to_owned(),
            }),
            AccessInbound::AccountUpsertExternalRequest(AccessAccountUpsertExternalRequest {
                request_id: "m5".to_owned(),
                provider: "ext".to_owned(),
                subject: "sub".to_owned(),
                label: "Ext".to_owned(),
                service: Some(false),
                permissions: vec!["daemon.read".to_owned()],
                metadata: None,
                allow_reactivate: None,
            }),
            AccessInbound::CredentialRevokeRequest(AccessCredentialRevokeRequest {
                request_id: "m6".to_owned(),
                credential_id: "cred_1".to_owned(),
            }),
            AccessInbound::InvitationCreateRequest(AccessInvitationCreateRequest {
                request_id: "m7".to_owned(),
                target_kind: "new_account".to_owned(),
                target_account_id: None,
                target_label: Some("Rogue".to_owned()),
                target_permissions: Some(vec!["daemon.read".to_owned()]),
                expires_in_ms: None,
            }),
            AccessInbound::InvitationRevokeRequest(AccessInvitationRevokeRequest {
                request_id: "m8".to_owned(),
                invitation_id: "inv_1".to_owned(),
            }),
            AccessInbound::SessionEvictRequest(AccessSessionEvictRequest {
                request_id: "m9".to_owned(),
                session_id: Some("sess_1".to_owned()),
                account_id: None,
            }),
            AccessInbound::SessionSetScopeRequest(AccessSessionSetScopeRequest {
                request_id: "m10".to_owned(),
                session_id: "sess_1".to_owned(),
                scope: None,
            }),
        ];

        for req in mutating_requests {
            let expected_id = access_request_id(&req).to_owned();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let sender = OutboundSender::new(tx, 1024 * 1024, cancel.clone());
            handle_access_message(
                req,
                SourceId::new(1),
                SubscriptionOwnership::Modern,
                None,
                &caller,
                &authz,
                &cancel,
                &state,
                &sender,
            )
            .await;
            let (frame, _) = rx.recv().await.expect("expected rpc_error frame");
            let WsMessage::Text(text) = frame else {
                panic!("expected text frame");
            };
            let parsed: Value = serde_json::from_str(&text).unwrap();
            let msg = &parsed["message"];
            assert_eq!(msg["type"], "rpc_error", "request {expected_id}: {parsed}");
            assert_eq!(msg["payload"]["requestId"], expected_id);
            assert_eq!(msg["payload"]["code"], "permission_denied");
            assert_eq!(
                msg["payload"]["error"],
                "Hub session cannot modify access control or permissions"
            );
        }

        // Read-only StatusGetRequest remains allowed.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let sender = OutboundSender::new(tx, 1024 * 1024, cancel.clone());
        handle_access_message(
            AccessInbound::StatusGetRequest(AccessStatusGetRequest {
                request_id: "r1".to_owned(),
            }),
            SourceId::new(1),
            SubscriptionOwnership::Modern,
            None,
            &caller,
            &authz,
            &cancel,
            &state,
            &sender,
        )
        .await;
        let (frame, _) = rx.recv().await.expect("expected status response frame");
        let WsMessage::Text(text) = frame else {
            panic!("expected text frame");
        };
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["message"]["type"], "access.status.get.response");
        assert_eq!(parsed["message"]["payload"]["requestId"], "r1");
    }
}
