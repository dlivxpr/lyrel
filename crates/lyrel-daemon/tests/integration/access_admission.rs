//! Behavioral tests for `AccessService`: 5-step admission, Ed25519 challenge,
//! pairing invitations (`consumed_at` -> `invite_used`), sign-in plugin hook,
//! password change eviction / self-lockout guard, and `format_hello_rejected_frame`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessError, AccessMode, AccessService, AccessTransport, ActiveSessionRegistry,
    AdmissionDecision, AdmissionSessionKind, DaemonKeyPair, HelloRejectionSpec, InvitationTarget,
    NoopSignInPluginHook, SignInPluginHook, SignInPluginOutcome, format_hello_rejected_frame,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_protocol::capabilities::HelloRejectionMode;
use lyrel_protocol::envelope::{
    DaemonPermission, DeviceKeyAlg, HelloRejectedAction, WsClientType, WsHelloAuth, WsHelloDevice,
    WsHelloMessage,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use tempfile::TempDir;
use tokio::sync::Notify;

struct StubPluginHook {
    calls: AtomicUsize,
    outcome: SignInPluginOutcome,
}

impl SignInPluginHook for StubPluginHook {
    fn authenticate(
        &self,
        _hello: &WsHelloMessage,
        _transport: AccessTransport,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = SignInPluginOutcome> + Send + '_>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        let out = self.outcome.clone();
        Box::pin(async move { out })
    }
}

fn setup_access(
    tmp: &TempDir,
    plugin: Arc<dyn SignInPluginHook>,
    limiter: Arc<PasswordAttemptLimiter>,
) -> (Arc<AccessService>, Arc<DaemonDatabase>) {
    let db = Arc::new(DaemonDatabase::open(&tmp.path().join("lyrel.db")).expect("open db"));
    let keypair = DaemonKeyPair::load_or_generate(tmp.path()).expect("daemon keypair");
    let svc = Arc::new(AccessService::new(
        Arc::clone(&db),
        tmp.path().to_path_buf(),
        "srv_test_02".to_owned(),
        keypair,
        limiter,
        plugin,
    ));
    (svc, db)
}

fn default_limiter() -> Arc<PasswordAttemptLimiter> {
    Arc::new(PasswordAttemptLimiter::new(PasswordAttemptLimiterConfig {
        free_failures: 100,
        ..PasswordAttemptLimiterConfig::default()
    }))
}

fn make_hello(
    client_id: &str,
    auth: Option<WsHelloAuth>,
    device: Option<WsHelloDevice>,
    invite: Option<String>,
) -> WsHelloMessage {
    WsHelloMessage {
        session_permissions: None,
        routed: None,
        host_link: None,
        producer: None,
        client_id: client_id.to_owned(),
        client_type: WsClientType::Browser,
        protocol_version: WS_PROTOCOL_VERSION as i64,
        auth,
        device,
        invite,
        app_version: None,
        client_info: None,
        capabilities: None,
    }
}

fn device_identity(seed_byte: u8) -> ([u8; 32], WsHelloDevice) {
    let seed = [seed_byte; 32];
    let pub_b64 = ed25519_public_key_b64(&seed);
    (
        seed,
        WsHelloDevice {
            alg: DeviceKeyAlg::Ed25519,
            public_key_b64: pub_b64,
            label: Some(format!("dev-{seed_byte}")),
        },
    )
}

#[test]
fn local_owner_ipc_grants_owner_directly() {
    let tmp = TempDir::new().unwrap();
    let (svc, _db) = setup_access(&tmp, Arc::new(NoopSignInPluginHook), default_limiter());

    let admission = svc.admit_local_owner_ipc();
    assert_eq!(admission.account_id, "owner");
    assert_eq!(admission.kind, AdmissionSessionKind::LocalOwnerIpc);
    assert_eq!(admission.permissions.len(), 9);
}

#[test]
fn ed25519_challenge_and_strict_verify() {
    let tmp = TempDir::new().unwrap();
    let (svc, _db) = setup_access(&tmp, Arc::new(NoopSignInPluginHook), default_limiter());

    let challenge = svc.create_challenge().expect("challenge generation");
    assert_eq!(challenge.server_id.as_deref(), Some("srv_test_02"));
    assert_eq!(challenge.daemon_public_key_b64, svc.daemon_public_key_b64());

    let (seed, dev) = device_identity(7);
    let sig = sign_device_auth(
        &seed,
        "srv_test_02",
        &challenge.daemon_public_key_b64,
        &challenge.nonce,
    );
    assert!(
        svc.verify_challenge_proof(&challenge.nonce, &dev.public_key_b64, &sig)
            .is_ok()
    );

    // Wrong nonce must fail
    assert!(
        svc.verify_challenge_proof("wrong-nonce", &dev.public_key_b64, &sig)
            .is_err()
    );

    // Wrong device key must fail
    let (_, other_dev) = device_identity(8);
    assert!(
        svc.verify_challenge_proof(&challenge.nonce, &other_dev.public_key_b64, &sig)
            .is_err()
    );
}

#[tokio::test]
async fn step1_pairing_invitation_ignores_password_and_shares_consumed_at() {
    let tmp = TempDir::new().unwrap();
    let plugin = Arc::new(StubPluginHook {
        calls: AtomicUsize::new(0),
        outcome: SignInPluginOutcome::Deny(HelloRejectionSpec {
            reason: "plugin_should_not_run".to_owned(),
            accepts: vec![],
            message: Some("plugin ran too early".to_owned()),
            action: None,
        }),
    });
    let (svc, _db) = setup_access(&tmp, plugin.clone(), default_limiter());

    // Set a host password to verify invite ignores accompanying wrong password.
    let active = ActiveSessionRegistry::new();
    svc.set_host_password(true, None, Some("real-host-password"), &active)
        .await
        .unwrap();

    // Create a new_account invitation
    let created = svc
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Laptop".to_owned(),
                permissions: PermissionPreset::Operator.expand(),
            },
            Utc::now() + ChronoDuration::minutes(10),
            "owner",
        )
        .unwrap();

    let (_seed, dev) = device_identity(11);
    let hello = make_hello(
        "c-invite",
        Some(WsHelloAuth::Password {
            password: "totally-wrong-password".to_owned(),
        }),
        Some(dev.clone()),
        Some(created.token.clone()),
    );

    let decision = svc
        .admit_network_hello(&hello, AccessTransport::Direct, Some(&dev))
        .await;
    match decision {
        AdmissionDecision::Admitted(adm) => {
            assert_eq!(adm.account_label, "Laptop");
            assert_eq!(adm.permissions, PermissionPreset::Operator.expand());
            assert!(matches!(
                adm.kind,
                AdmissionSessionKind::DeviceCredential { .. }
            ));
        }
        other => panic!("expected invitation admission, got {other:?}"),
    }
    assert_eq!(
        plugin.calls.load(Ordering::Acquire),
        0,
        "step 1 invite must win before step 2 plugin hook"
    );

    // Reusing the redeemed invitation returns invite_used.
    let (_seed2, dev2) = device_identity(12);
    let reuse_hello = make_hello("c-reuse", None, Some(dev2.clone()), Some(created.token));
    let reuse_decision = svc
        .admit_network_hello(&reuse_hello, AccessTransport::Direct, Some(&dev2))
        .await;
    assert!(matches!(
        reuse_decision,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "invite_used"
    ));

    // Cancelling (revoking) an unused invitation shares consumed_at and also reports invite_used.
    let to_cancel = svc
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Tablet".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            Utc::now() + ChronoDuration::minutes(10),
            "owner",
        )
        .unwrap();
    svc.revoke_invitation(&to_cancel.id).unwrap();
    let cancel_hello = make_hello("c-cancel", None, Some(dev2.clone()), Some(to_cancel.token));
    let cancel_decision = svc
        .admit_network_hello(&cancel_hello, AccessTransport::Direct, Some(&dev2))
        .await;
    assert!(matches!(
        cancel_decision,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "invite_used"
    ));

    // Expired invitation reports invite_expired.
    let expired = svc
        .create_invitation(
            InvitationTarget::ExistingAccount {
                account_id: "owner".to_owned(),
            },
            Utc::now() - ChronoDuration::seconds(5),
            "owner",
        )
        .unwrap();
    let exp_hello = make_hello("c-exp", None, Some(dev2.clone()), Some(expired.token));
    assert!(matches!(
        svc.admit_network_hello(&exp_hello, AccessTransport::Direct, Some(&dev2)).await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "invite_expired"
    ));

    // Unknown invitation reports invalid_invite.
    let bad_hello = make_hello(
        "c-bad",
        None,
        Some(dev2.clone()),
        Some("nonexistent-token".to_owned()),
    );
    assert!(matches!(
        svc.admit_network_hello(&bad_hello, AccessTransport::Direct, Some(&dev2)).await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "invalid_invite"
    ));
}

#[tokio::test]
async fn plugin_credential_skips_step1_invite_and_runs_step2_hook() {
    let tmp = TempDir::new().unwrap();
    let plugin = Arc::new(StubPluginHook {
        calls: AtomicUsize::new(0),
        outcome: SignInPluginOutcome::Allow {
            account_id: "plugin-user".to_owned(),
            label: "SSO User".to_owned(),
            permissions: PermissionPreset::Viewer.expand(),
        },
    });
    let (svc, _db) = setup_access(&tmp, plugin.clone(), default_limiter());

    let invite = svc
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "ShouldRemainUnused".to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            Utc::now() + ChronoDuration::minutes(10),
            "owner",
        )
        .unwrap();

    let hello = make_hello(
        "c-plugin",
        Some(WsHelloAuth::Plugin {
            plugin_id: Some("sso".to_owned()),
            payload: Some(BTreeMap::new()),
        }),
        None,
        Some(invite.token.clone()),
    );
    let decision = svc
        .admit_network_hello(&hello, AccessTransport::Direct, None)
        .await;
    match decision {
        AdmissionDecision::Admitted(adm) => {
            assert_eq!(adm.account_id, "plugin-user");
            assert_eq!(adm.permissions, PermissionPreset::Viewer.expand());
            assert!(matches!(adm.kind, AdmissionSessionKind::Plugin { .. }));
        }
        other => panic!("expected plugin admission, got {other:?}"),
    }
    assert_eq!(plugin.calls.load(Ordering::Acquire), 1);

    // Invitation must NOT have been consumed!
    let (_s, dev) = device_identity(21);
    let invite_hello = make_hello(
        "c-inv-still-valid",
        None,
        Some(dev.clone()),
        Some(invite.token),
    );
    assert!(matches!(
        svc.admit_network_hello(&invite_hello, AccessTransport::Direct, Some(&dev))
            .await,
        AdmissionDecision::Admitted(_)
    ));
}

#[tokio::test]
async fn step3_device_credential_step4_password_and_step5_open_or_protected() {
    let tmp = TempDir::new().unwrap();
    let (svc, _db) = setup_access(&tmp, Arc::new(NoopSignInPluginHook), default_limiter());
    let active = ActiveSessionRegistry::new();

    // Enroll a device credential via invitation
    let inv = svc
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "Enrolled".to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            Utc::now() + ChronoDuration::minutes(10),
            "owner",
        )
        .unwrap();
    let (_seed, dev) = device_identity(31);
    let first = svc
        .admit_network_hello(
            &make_hello("c-enroll", None, Some(dev.clone()), Some(inv.token)),
            AccessTransport::Direct,
            Some(&dev),
        )
        .await;
    let (account_id, credential_id) = match first {
        AdmissionDecision::Admitted(adm) => match adm.kind {
            AdmissionSessionKind::DeviceCredential { credential_id } => {
                (adm.account_id, credential_id)
            }
            other => panic!("expected DeviceCredential, got {other:?}"),
        },
        other => panic!("expected Admitted, got {other:?}"),
    };

    // Enable host password: enrolled credential still gets admitted at step 3!
    svc.set_host_password(true, None, Some("secret-123"), &active)
        .await
        .unwrap();
    assert!(matches!(
        svc.admit_network_hello(
            &make_hello("c-dev", None, Some(dev.clone()), None),
            AccessTransport::Direct,
            Some(&dev),
        )
        .await,
        AdmissionDecision::Admitted(_)
    ));

    // Unenrolled client without password -> password_required
    assert!(matches!(
        svc.admit_network_hello(
            &make_hello("c-nopw", None, None, None),
            AccessTransport::Direct,
            None,
        )
        .await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "password_required"
    ));

    // Unenrolled client with wrong password -> incorrect_password
    assert!(matches!(
        svc.admit_network_hello(
            &make_hello(
                "c-badpw",
                Some(WsHelloAuth::Password { password: "wrong".to_owned() }),
                None,
                None,
            ),
            AccessTransport::Direct,
            None,
        )
        .await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "incorrect_password"
    ));

    // Unenrolled client with correct password -> PasswordOnly
    match svc
        .admit_network_hello(
            &make_hello(
                "c-okpw",
                Some(WsHelloAuth::Password {
                    password: "secret-123".to_owned(),
                }),
                None,
                None,
            ),
            AccessTransport::Direct,
            None,
        )
        .await
    {
        AdmissionDecision::Admitted(adm) => {
            assert_eq!(adm.kind, AdmissionSessionKind::PasswordOnly);
        }
        other => panic!("expected PasswordOnly, got {other:?}"),
    }

    // Revoke credential -> credential_revoked
    svc.revoke_credential(&credential_id).unwrap();
    assert!(matches!(
        svc.admit_network_hello(
            &make_hello("c-rev", None, Some(dev.clone()), None),
            AccessTransport::Direct,
            Some(&dev),
        )
        .await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "credential_revoked"
    ));

    // Revoke account + re-enroll? Better test account_revoked directly:
    let inv2 = svc
        .create_invitation(
            InvitationTarget::ExistingAccount {
                account_id: account_id.clone(),
            },
            Utc::now() + ChronoDuration::minutes(10),
            "owner",
        )
        .unwrap();
    let (_s2, dev2) = device_identity(32);
    svc.admit_network_hello(
        &make_hello("c-dev2", None, Some(dev2.clone()), Some(inv2.token)),
        AccessTransport::Direct,
        Some(&dev2),
    )
    .await;
    svc.revoke_account(&account_id).unwrap();
    assert!(matches!(
        svc.admit_network_hello(
            &make_hello("c-acc-rev", None, Some(dev2.clone()), None),
            AccessTransport::Direct,
            Some(&dev2),
        )
        .await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "account_revoked"
    ));

    // Remove password -> open mode grants owner on direct transport
    svc.set_host_password(true, None, None, &active)
        .await
        .unwrap();
    match svc
        .admit_network_hello(
            &make_hello("c-open", None, None, None),
            AccessTransport::Direct,
            None,
        )
        .await
    {
        AdmissionDecision::Admitted(adm) => {
            assert_eq!(adm.kind, AdmissionSessionKind::OpenMode);
            assert_eq!(adm.account_id, "owner");
        }
        other => panic!("expected OpenMode, got {other:?}"),
    }

    // One-way relay_requires_auth latch blocks relay even in open mode and cannot be unset
    svc.set_policy(None, Some(true)).unwrap();
    assert!(matches!(
        svc.admit_network_hello(&make_hello("c-relay", None, None, None), AccessTransport::Relay, None)
            .await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "auth_required"
    ));
    let after = svc.set_policy(Some(AccessMode::Open), Some(false)).unwrap();
    assert!(
        after.relay_requires_auth,
        "relay_requires_auth must be a one-way latch"
    );

    // Protected mode rejects unauthenticated direct connection
    svc.set_policy(Some(AccessMode::Protected), None).unwrap();
    assert!(matches!(
        svc.admit_network_hello(&make_hello("c-prot", None, None, None), AccessTransport::Direct, None)
            .await,
        AdmissionDecision::Rejected(ref spec) if spec.reason == "auth_required"
    ));
}

#[tokio::test]
async fn password_change_evicts_password_only_and_guards_remote_self_lockout() {
    let tmp = TempDir::new().unwrap();
    let (svc, _db) = setup_access(&tmp, Arc::new(NoopSignInPluginHook), default_limiter());
    let active = ActiveSessionRegistry::new();

    // Enroll an admin device credential
    let inv = svc
        .create_invitation(
            InvitationTarget::NewAccount {
                label: "AdminDevice".to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            Utc::now() + ChronoDuration::minutes(10),
            "owner",
        )
        .unwrap();
    let (_s, dev) = device_identity(41);
    let enrolled_cred_id = match svc
        .admit_network_hello(
            &make_hello("c-admin", None, Some(dev.clone()), Some(inv.token)),
            AccessTransport::Direct,
            Some(&dev),
        )
        .await
    {
        AdmissionDecision::Admitted(adm) => match adm.kind {
            AdmissionSessionKind::DeviceCredential { credential_id } => credential_id,
            other => panic!("expected DeviceCredential, got {other:?}"),
        },
        other => panic!("expected Admitted, got {other:?}"),
    };

    // Remote caller without enrolledCredentialId must be rejected to prevent self-lockout
    let err = svc
        .set_host_password(false, None, Some("pw-1"), &active)
        .await
        .expect_err("remote without enrolledCredentialId must fail");
    assert!(matches!(err, AccessError::SelfLockoutPrevented(_)));

    // Remote caller with unknown credential must fail
    let err = svc
        .set_host_password(false, Some("missing-cred"), Some("pw-1"), &active)
        .await
        .expect_err("unknown enrolledCredentialId must fail");
    assert!(matches!(err, AccessError::SelfLockoutPrevented(_)));

    // Remote caller with valid active admin enrolledCredentialId succeeds
    svc.set_host_password(false, Some(&enrolled_cred_id), Some("pw-1"), &active)
        .await
        .unwrap();

    // Register one PasswordOnly session, one DeviceCredential session, and one LocalOwnerIpc session
    let pw_token = active.register(AdmissionSessionKind::PasswordOnly);
    let dev_token = active.register(AdmissionSessionKind::DeviceCredential {
        credential_id: enrolled_cred_id.clone(),
    });
    let ipc_token = active.register(AdmissionSessionKind::LocalOwnerIpc);

    // Changing password immediately evicts ONLY PasswordOnly sessions
    let evicted = svc
        .set_host_password(false, Some(&enrolled_cred_id), Some("pw-2"), &active)
        .await
        .unwrap();
    assert_eq!(evicted, 1);
    assert!(pw_token.cancel.is_cancelled());
    assert!(!dev_token.cancel.is_cancelled());
    assert!(!ipc_token.cancel.is_cancelled());

    // Register another PasswordOnly session and remove password -> evicted again
    let pw_token_2 = active.register(AdmissionSessionKind::PasswordOnly);
    let evicted2 = svc
        .set_host_password(true, None, None, &active)
        .await
        .unwrap();
    assert_eq!(evicted2, 1);
    assert!(pw_token_2.cancel.is_cancelled());
    assert!(!dev_token.cancel.is_cancelled());
}

#[tokio::test]
async fn queue_full_throttles_before_invoking_sign_in_plugin_hook() {
    let tmp = TempDir::new().unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(PasswordAttemptLimiterConfig {
        max_concurrent: 1,
        max_queued: 0,
        free_failures: 10,
        ..PasswordAttemptLimiterConfig::default()
    }));
    let plugin = Arc::new(StubPluginHook {
        calls: AtomicUsize::new(0),
        outcome: SignInPluginOutcome::None,
    });
    let (svc, _db) = setup_access(&tmp, plugin.clone(), limiter.clone());
    let active = ActiveSessionRegistry::new();
    svc.set_host_password(true, None, Some("pw"), &active)
        .await
        .unwrap();

    let hold = Arc::new(Notify::new());
    let hold_clone = Arc::clone(&hold);
    let holder = tokio::spawn({
        let limiter = limiter.clone();
        async move {
            limiter
                .run(|| async move {
                    hold_clone.notified().await;
                    true
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !limiter.is_queue_full() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let decision = svc
        .admit_network_hello(
            &make_hello(
                "c-flood",
                Some(WsHelloAuth::Password {
                    password: "pw".to_owned(),
                }),
                None,
                None,
            ),
            AccessTransport::Direct,
            None,
        )
        .await;
    assert!(matches!(decision, AdmissionDecision::Throttled));
    assert_eq!(
        plugin.calls.load(Ordering::Acquire),
        0,
        "limiter queue-full must short-circuit BEFORE invoking sign-in plugin hook"
    );

    hold.notify_waiters();
    holder.await.unwrap();
}

#[test]
fn format_hello_rejected_frame_respects_negotiated_rejection_mode() {
    let spec = HelloRejectionSpec {
        reason: "invite_used".to_owned(),
        accepts: vec!["password".to_owned()],
        message: Some("Invitation was already used or cancelled".to_owned()),
        action: Some(HelloRejectedAction::OpenUrl {
            url: "https://example.com/pair".to_owned(),
            label: Some("Pair".to_owned()),
        }),
    };

    // Evolvable: preserves everything verbatim
    let evolvable = format_hello_rejected_frame(HelloRejectionMode::Evolvable, false, &spec)
        .expect("evolvable frame");
    assert_eq!(evolvable.reason, "invite_used");
    assert_eq!(evolvable.accepts, Some(vec!["password".to_owned()]));
    assert_eq!(
        evolvable.message.as_deref(),
        Some("Invitation was already used or cancelled")
    );
    assert!(evolvable.action.is_some());

    // Legacy: downgrades unknown reason to password_required when accepts contains "password"
    let legacy = format_hello_rejected_frame(HelloRejectionMode::Legacy, false, &spec)
        .expect("legacy frame");
    assert_eq!(legacy.reason, "password_required");
    assert_eq!(legacy.accepts, Some(vec!["password".to_owned()]));
    assert!(legacy.message.is_none());
    assert!(legacy.action.is_none());

    // Legacy without password acceptance downgrades to incompatible_protocol
    let no_pw_spec = HelloRejectionSpec {
        reason: "credential_revoked".to_owned(),
        accepts: vec!["device_key".to_owned()],
        message: Some("revoked".to_owned()),
        action: None,
    };
    let legacy_no_pw = format_hello_rejected_frame(HelloRejectionMode::Legacy, false, &no_pw_spec)
        .expect("legacy no pw frame");
    assert_eq!(legacy_no_pw.reason, "incompatible_protocol");
    assert_eq!(legacy_no_pw.accepts, Some(vec![]));

    // CloseOnly with !has_auth emits no frame (close code + reason only)
    assert!(format_hello_rejected_frame(HelloRejectionMode::CloseOnly, false, &spec).is_none());

    // CloseOnly with has_auth emits legacy-downgraded frame
    let close_with_auth = format_hello_rejected_frame(HelloRejectionMode::CloseOnly, true, &spec)
        .expect("close with auth frame");
    assert_eq!(close_with_auth.reason, "password_required");
    assert!(close_with_auth.message.is_none());

    // Legacy known reasons pass through unchanged
    let wrong_pw = HelloRejectionSpec {
        reason: "incorrect_password".to_owned(),
        accepts: vec!["password".to_owned()],
        message: Some("Incorrect password".to_owned()),
        action: None,
    };
    let legacy_wrong_pw =
        format_hello_rejected_frame(HelloRejectionMode::Legacy, true, &wrong_pw).unwrap();
    assert_eq!(legacy_wrong_pw.reason, "incorrect_password");

    // Suppress unused import warning on DaemonPermission if compiler trims
    let _ = DaemonPermission::DaemonRead;
}
