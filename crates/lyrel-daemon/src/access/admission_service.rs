//! 5-step network admission state machine, Ed25519 challenge-proof verification,
//! and `hello.rejected` downgrade formatting.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::device_auth::verify_device_auth;
use lyrel_crypto::error::CryptoError;
use lyrel_plugin_sdk::hooks::PluginHookName;
use lyrel_protocol::capabilities::HelloRejectionMode;
use lyrel_protocol::envelope::{
    WsHelloAuth, WsHelloChallengeMessage, WsHelloDevice, WsHelloMessage, WsHelloRejectedMessage,
};
use serde_json::json;

use crate::authorization::ALL_DAEMON_PERMISSIONS;
use crate::password_limiter::{PasswordVerifyOutcome, verify_password_blocking};

use super::accounts_invitations::DeviceLookup;
use super::{
    AccessError, AccessMode, AccessPolicy, AccessService, AccessTransport, AdmissionDecision,
    AdmissionSessionKind, HelloRejectionSpec, SessionAdmission, SignInPluginOutcome,
    is_reserved_plugin_principal, transport_label,
};

const LEGACY_HELLO_REJECTED_REASONS: [&str; 3] = [
    "password_required",
    "incorrect_password",
    "incompatible_protocol",
];

impl AccessService {
    /// Local Owner IPC immediately receives full `owner` permissions with no challenge.
    pub fn admit_local_owner_ipc(&self) -> SessionAdmission {
        SessionAdmission {
            account_id: "owner".to_owned(),
            account_label: "Owner".to_owned(),
            permissions: ALL_DAEMON_PERMISSIONS.to_vec(),
            kind: AdmissionSessionKind::LocalOwnerIpc,
        }
    }

    /// Creates a fresh `hello.challenge` with a CSPRNG nonce.
    ///
    /// Fails closed with [`AccessError::Entropy`] if the OS CSPRNG fails rather than emitting a
    /// predictable nonce.
    pub fn create_challenge(&self) -> Result<WsHelloChallengeMessage, AccessError> {
        let mut nonce_bytes = [0u8; 32];
        getrandom::fill(&mut nonce_bytes).map_err(|e| AccessError::Entropy(e.to_string()))?;
        let nonce = STANDARD.encode(nonce_bytes);
        Ok(WsHelloChallengeMessage {
            nonce,
            daemon_public_key_b64: self.keypair.public_key_b64().to_owned(),
            server_id: Some(self.server_id.clone()),
        })
    }

    /// Strictly verifies a client's Ed25519 signature over
    /// `paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`.
    pub fn verify_challenge_proof(
        &self,
        nonce: &str,
        public_key_b64: &str,
        signature_b64: &str,
    ) -> Result<(), CryptoError> {
        verify_device_auth(
            public_key_b64,
            &self.server_id,
            self.keypair.public_key_b64(),
            nonce,
            signature_b64,
        )
    }

    /// Executes the strict 5-step network admission state machine after Ed25519 proof verification:
    /// ① Pairing invitation (when plugin credential is NOT also supplied; ignores accompanying password)
    /// ② Sign-in plugin extension hook
    /// ③ Unrevoked device credential (`device_credentials`)
    /// ④ Host password (verified via global `PasswordAttemptLimiter` on `spawn_blocking`)
    /// ⑤ Open mode grants `owner`, protected mode (or relay with latch) rejects.
    pub async fn admit_network_hello(
        &self,
        hello: &WsHelloMessage,
        transport: AccessTransport,
        proven_device: Option<&WsHelloDevice>,
    ) -> AdmissionDecision {
        let decision = self
            .admit_network_hello_inner(hello, transport, proven_device)
            .await;
        let hooks = self.plugin_hooks();
        match decision {
            AdmissionDecision::Admitted(admission) => {
                if let Some(ref h) = hooks {
                    let check = h
                        .run_blocking(
                            PluginHookName::AccessAdmitBefore,
                            json!({
                                "accountId": admission.account_id,
                                "accountLabel": admission.account_label,
                                "clientId": hello.client_id,
                                "transport": transport_label(transport),
                            }),
                            None,
                        )
                        .await;
                    if let Err(err) = check {
                        let spec = HelloRejectionSpec {
                            reason: err.code.clone(),
                            accepts: self.accepted_methods(),
                            message: Some(err.message.clone()),
                            action: None,
                        };
                        h.emit_fire_and_forget(
                            PluginHookName::AccessDeniedAfter,
                            json!({
                                "clientId": hello.client_id,
                                "accountId": admission.account_id,
                                "reason": err.code,
                                "message": err.message,
                                "transport": transport_label(transport),
                            }),
                        );
                        return AdmissionDecision::Rejected(spec);
                    }
                    h.emit_fire_and_forget(
                        PluginHookName::AccessAdmitAfter,
                        json!({
                            "accountId": admission.account_id,
                            "accountLabel": admission.account_label,
                            "clientId": hello.client_id,
                            "transport": transport_label(transport),
                        }),
                    );
                }
                AdmissionDecision::Admitted(admission)
            }
            AdmissionDecision::Rejected(spec) => {
                if let Some(ref h) = hooks {
                    h.emit_fire_and_forget(
                        PluginHookName::AccessDeniedAfter,
                        json!({
                            "clientId": hello.client_id,
                            "reason": spec.reason,
                            "message": spec.message,
                            "transport": transport_label(transport),
                        }),
                    );
                }
                AdmissionDecision::Rejected(spec)
            }
            AdmissionDecision::Throttled => AdmissionDecision::Throttled,
        }
    }

    async fn admit_network_hello_inner(
        &self,
        hello: &WsHelloMessage,
        transport: AccessTransport,
        proven_device: Option<&WsHelloDevice>,
    ) -> AdmissionDecision {
        // Hard-reject external clients attempting to claim the reserved `plugin:<id>` namespace.
        if is_reserved_plugin_principal(&hello.client_id)
            || matches!(
                &hello.auth,
                Some(WsHelloAuth::LocalCredential { token })
                    if is_reserved_plugin_principal(token)
            )
        {
            return AdmissionDecision::Rejected(HelloRejectionSpec {
                reason: "reserved_identity".to_owned(),
                accepts: self.accepted_methods(),
                message: Some(
                    "The 'plugin:<id>' service account identity is reserved for internal plugin subprocesses"
                        .to_owned(),
                ),
                action: None,
            });
        }

        let has_plugin_auth = matches!(hello.auth, Some(WsHelloAuth::Plugin { .. }));
        let use_invite_step = hello.invite.is_some() && !has_plugin_auth;
        let sent_password = match (&hello.auth, use_invite_step) {
            (Some(WsHelloAuth::Password { password }), false) => Some(password.clone()),
            _ => None,
        };

        // Fast-fail with 1013 BEFORE invoking Sign-in plugin hooks when the limiter queue is full.
        if self.has_host_password()
            && sent_password.is_some()
            && self.password_limiter.is_queue_full()
        {
            return AdmissionDecision::Throttled;
        }

        // Step ①: Pairing invitation (only when plugin credential is NOT supplied).
        // Any accompanying password is ignored.
        if use_invite_step && let Some(invite_token) = hello.invite.as_deref() {
            return self.redeem_invitation(invite_token, proven_device, &hello.client_type);
        }

        // Step ②: Sign-in plugin extension hook.
        let sign_in_plugin = self
            .sign_in_plugin
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match sign_in_plugin.authenticate(hello, transport).await {
            SignInPluginOutcome::Allow {
                account_id,
                label,
                permissions,
            } => {
                if is_reserved_plugin_principal(&account_id) {
                    return AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "reserved_identity".to_owned(),
                        accepts: self.accepted_methods(),
                        message: Some(
                            "Sign-in plugins may not impersonate reserved 'plugin:<id>' accounts"
                                .to_owned(),
                        ),
                        action: None,
                    });
                }
                return AdmissionDecision::Admitted(SessionAdmission {
                    account_id: account_id.clone(),
                    account_label: label,
                    permissions,
                    kind: AdmissionSessionKind::Plugin { account_id },
                });
            }
            SignInPluginOutcome::Deny(spec) => {
                return AdmissionDecision::Rejected(spec);
            }
            SignInPluginOutcome::None => {}
        }

        // Step ③: Unrevoked device credential persisted in `device_credentials`.
        if let Some(device) = proven_device {
            match self.lookup_device_credential(&device.public_key_b64) {
                Ok(DeviceLookup::FoundActive(admission)) => {
                    if is_reserved_plugin_principal(&admission.account_id) {
                        return AdmissionDecision::Rejected(HelloRejectionSpec {
                            reason: "reserved_identity".to_owned(),
                            accepts: self.accepted_methods(),
                            message: Some(
                                "Reserved 'plugin:<id>' identity cannot authenticate over network WS"
                                    .to_owned(),
                            ),
                            action: None,
                        });
                    }
                    return AdmissionDecision::Admitted(admission);
                }
                Ok(DeviceLookup::RevokedCredential) => {
                    return AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "credential_revoked".to_owned(),
                        accepts: self.accepted_methods(),
                        message: Some("Device access revoked".to_owned()),
                        action: None,
                    });
                }
                Ok(DeviceLookup::RevokedAccount) => {
                    return AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "account_revoked".to_owned(),
                        accepts: self.accepted_methods(),
                        message: Some("Account revoked".to_owned()),
                        action: None,
                    });
                }
                Ok(DeviceLookup::NotFound) | Err(_) => {}
            }
        }

        // Step ④: Host password (verified on spawn_blocking behind global PasswordAttemptLimiter).
        let current_hash = {
            let guard = self
                .password_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.hash.clone()
        };
        if let Some(hash) = current_hash {
            let Some(candidate) = sent_password else {
                return AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "password_required".to_owned(),
                    accepts: vec!["password".to_owned()],
                    message: Some("Password required".to_owned()),
                    action: None,
                });
            };
            let hash_string = hash.to_string();
            let outcome = self
                .password_limiter
                .run(|| async move {
                    verify_password_blocking(candidate, hash_string)
                        .await
                        .unwrap_or(false)
                })
                .await;
            return match outcome {
                PasswordVerifyOutcome::Ok => AdmissionDecision::Admitted(SessionAdmission {
                    account_id: "owner".to_owned(),
                    account_label: "Owner".to_owned(),
                    permissions: ALL_DAEMON_PERMISSIONS.to_vec(),
                    kind: AdmissionSessionKind::PasswordOnly,
                }),
                PasswordVerifyOutcome::Invalid => AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "incorrect_password".to_owned(),
                    accepts: vec!["password".to_owned()],
                    message: Some("Incorrect password".to_owned()),
                    action: None,
                }),
                PasswordVerifyOutcome::Throttled => AdmissionDecision::Throttled,
            };
        }

        // Step ⑤: Open mode grants owner; protected mode (or relay with latch) rejects.
        let policy = self.get_policy().unwrap_or(AccessPolicy {
            mode: AccessMode::Protected,
            relay_requires_auth: true,
        });
        let requires_auth = policy.mode == AccessMode::Protected
            || (transport == AccessTransport::Relay && policy.relay_requires_auth);
        if requires_auth {
            return AdmissionDecision::Rejected(HelloRejectionSpec {
                reason: "auth_required".to_owned(),
                accepts: self.accepted_methods(),
                message: Some("Authentication required".to_owned()),
                action: None,
            });
        }

        AdmissionDecision::Admitted(SessionAdmission {
            account_id: "owner".to_owned(),
            account_label: "Owner".to_owned(),
            permissions: ALL_DAEMON_PERMISSIONS.to_vec(),
            kind: AdmissionSessionKind::OpenMode,
        })
    }

    pub(super) fn accepted_methods(&self) -> Vec<String> {
        let mut accepts = Vec::new();
        if self.has_host_password() {
            accepts.push("password".to_owned());
        }
        accepts.push("device_key".to_owned());
        accepts
    }
}

/// Formats a `hello.rejected` envelope according to [`HelloRejectionMode`].
///
/// Mirrors Paseo `formatHelloRejectedFrame`:
/// - `Evolvable`: preserves `reason`, `accepts`, `message`, and `action`.
/// - `Legacy`: keeps only `{"password_required", "incorrect_password", "incompatible_protocol"}`;
///   downgrades any other reason to `"password_required"` if `accepts` includes `"password"`, else
///   `"incompatible_protocol"`. Strips `message` and `action`.
/// - `CloseOnly`: returns `None` when `!has_auth` (bare close code/reason only); otherwise emits
///   the legacy-downgraded frame.
pub fn format_hello_rejected_frame(
    mode: HelloRejectionMode,
    has_auth: bool,
    spec: &HelloRejectionSpec,
) -> Option<WsHelloRejectedMessage> {
    match mode {
        HelloRejectionMode::Evolvable => Some(WsHelloRejectedMessage {
            reason: spec.reason.clone(),
            accepts: Some(spec.accepts.clone()),
            message: spec.message.clone(),
            action: spec.action.clone(),
        }),
        HelloRejectionMode::CloseOnly if !has_auth => None,
        HelloRejectionMode::Legacy | HelloRejectionMode::CloseOnly => {
            let accepts_password = spec.accepts.iter().any(|a| a == "password");
            let legacy_reason = if LEGACY_HELLO_REJECTED_REASONS.contains(&spec.reason.as_str()) {
                spec.reason.clone()
            } else if accepts_password {
                "password_required".to_owned()
            } else {
                "incompatible_protocol".to_owned()
            };
            let legacy_accepts = if legacy_reason != "incompatible_protocol" && accepts_password {
                vec!["password".to_owned()]
            } else {
                Vec::new()
            };
            Some(WsHelloRejectedMessage {
                reason: legacy_reason,
                accepts: Some(legacy_accepts),
                message: None,
                action: None,
            })
        }
    }
}

/// Returns a concise RFC 6455 close reason string for a `hello.rejected` reason.
pub fn close_reason_for_hello_rejection(reason: &str) -> &'static str {
    match reason {
        "password_required" => "Password required",
        "incorrect_password" => "Incorrect password",
        "incompatible_protocol" => "Incompatible protocol version",
        "auth_required" => "Authentication required",
        "invalid_credential" => "Invalid credential",
        "credential_revoked" => "Device access revoked",
        "invalid_invite" => "Invalid invite",
        "invite_expired" => "Invite expired",
        "invite_used" => "Invite already used",
        "account_revoked" => "Account revoked",
        _ => "Connection refused",
    }
}
