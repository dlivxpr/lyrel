//! Behavioral tests for `AuthorizationService` (9 semantic permissions, presets, domain ops, scoped grants).

use lyrel_daemon::authorization::{
    ALL_DAEMON_PERMISSIONS, AuthorizationService, Grant, GrantScope, InboundOperation,
    LegacyStatusKind, NON_HUB_CLIENT_PERMISSIONS, OutboundOperation, PermissionPreset,
    PermissionRequirement, ResourceTarget, SessionAuthorization,
};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::daemon::{DaemonInbound, DaemonOutbound, StatusPayload};
use lyrel_protocol::session::{SessionInboundMessage, SessionOutboundMessage};

#[test]
fn permission_constants_and_presets_expand_to_explicit_additive_grants() {
    assert_eq!(ALL_DAEMON_PERMISSIONS.len(), 9);
    assert_eq!(NON_HUB_CLIENT_PERMISSIONS.len(), 8);
    assert!(!NON_HUB_CLIENT_PERMISSIONS.contains(&DaemonPermission::HubExecute));

    let owner = PermissionPreset::Owner.expand();
    assert_eq!(owner.len(), 9);
    for perm in ALL_DAEMON_PERMISSIONS {
        assert!(owner.contains(&perm));
    }

    let operator = PermissionPreset::Operator.expand();
    assert!(operator.contains(&DaemonPermission::DaemonRead));
    assert!(operator.contains(&DaemonPermission::WorkspaceRead));
    assert!(operator.contains(&DaemonPermission::WorkspaceWrite));
    assert!(operator.contains(&DaemonPermission::WorkspaceManage));
    assert!(operator.contains(&DaemonPermission::AutomationManage));
    assert!(!operator.contains(&DaemonPermission::DaemonManage));
    assert!(!operator.contains(&DaemonPermission::AccessManage));
    assert!(!operator.contains(&DaemonPermission::TunnelManage));
    assert!(!operator.contains(&DaemonPermission::HubExecute));

    let viewer = PermissionPreset::Viewer.expand();
    assert_eq!(
        viewer,
        vec![
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceRead
        ]
    );
}

#[test]
fn dual_all_permission_requirement_enforced_for_password_set() {
    let svc = AuthorizationService::new();

    let only_daemon = SessionAuthorization::from_permissions([DaemonPermission::DaemonManage]);
    let only_access = SessionAuthorization::from_permissions([DaemonPermission::AccessManage]);
    let both = SessionAuthorization::from_permissions([
        DaemonPermission::DaemonManage,
        DaemonPermission::AccessManage,
    ]);

    assert!(
        svc.check_inbound(&only_daemon, InboundOperation::DaemonAuthPasswordSetRequest)
            .is_err()
    );
    assert!(
        svc.check_inbound(&only_access, InboundOperation::DaemonAuthPasswordSetRequest)
            .is_err()
    );
    assert!(
        svc.check_inbound(&both, InboundOperation::DaemonAuthPasswordSetRequest)
            .is_ok()
    );

    assert!(
        svc.check_outbound(
            &only_daemon,
            OutboundOperation::DaemonAuthPasswordSetResponse
        )
        .is_err()
    );
    assert!(
        svc.check_outbound(
            &only_access,
            OutboundOperation::DaemonAuthPasswordSetResponse
        )
        .is_err()
    );
    assert!(
        svc.check_outbound(&both, OutboundOperation::DaemonAuthPasswordSetResponse)
            .is_ok()
    );
}

#[test]
fn non_hub_client_permissions_allow_any_client_perm_but_deny_hub_only() {
    let svc = AuthorizationService::new();
    let hub_only = SessionAuthorization::from_permissions([DaemonPermission::HubExecute]);

    for op in [
        InboundOperation::AccessStatusGetRequest,
        InboundOperation::AccessAccountsListRequest,
        InboundOperation::AccessAccountUpdateRequest,
        InboundOperation::AccessAccountAvatarSetRequest,
        InboundOperation::AccessAccountAvatarGetRequest,
        InboundOperation::AccessCredentialRevokeRequest,
        InboundOperation::PluginRpcInvokeRequest,
        InboundOperation::PluginRpcSubscribeRequest,
    ] {
        assert!(
            svc.check_inbound(&hub_only, op).is_err(),
            "{op:?} must reject hub-only"
        );
        for perm in NON_HUB_CLIENT_PERMISSIONS {
            let auth = SessionAuthorization::from_permissions([perm]);
            assert!(
                svc.check_inbound(&auth, op).is_ok(),
                "{op:?} must allow {perm:?}"
            );
        }
    }

    for op in [
        OutboundOperation::PluginRpcEvent,
        OutboundOperation::PluginRpcClosed,
        OutboundOperation::AccessAccountsChanged,
    ] {
        assert!(svc.check_outbound(&hub_only, op).is_err());
        let reader = SessionAuthorization::from_permissions([DaemonPermission::DaemonRead]);
        assert!(svc.check_outbound(&reader, op).is_ok());
    }
}

#[test]
fn zero_permission_operations_allow_even_empty_grants() {
    let svc = AuthorizationService::new();
    let empty = SessionAuthorization::from_permissions([]);

    for op in [
        InboundOperation::HostsLinkOpenRequest,
        InboundOperation::HostsLinkAckRequest,
        InboundOperation::HostsRouteOpenRequest,
        InboundOperation::HostsRouteFrameRequest,
        InboundOperation::HostsRouteCloseRequest,
        InboundOperation::SubscriptionReleaseRequest,
    ] {
        assert!(
            svc.check_inbound(&empty, op).is_ok(),
            "{op:?} must require no permission"
        );
    }

    for op in [
        OutboundOperation::HostsLinkOpenResponse,
        OutboundOperation::HostsRouteOpenResponse,
        OutboundOperation::HostsRouteFrame,
        OutboundOperation::HostsRouteClosed,
        OutboundOperation::SubscriptionReleaseResponse,
        OutboundOperation::RpcError,
    ] {
        assert!(
            svc.check_outbound(&empty, op).is_ok(),
            "{op:?} must require no permission"
        );
    }
}

#[test]
fn full_9_permission_positive_and_negative_matrix() {
    let svc = AuthorizationService::new();

    // (operation, exact permissions that ALLOW it; every other single permission must DENY it)
    let cases: &[(InboundOperation, &[DaemonPermission])] = &[
        (
            InboundOperation::DaemonGetStatusRequest,
            &[DaemonPermission::DaemonRead],
        ),
        (
            InboundOperation::SetDaemonConfigRequest,
            &[DaemonPermission::DaemonManage],
        ),
        (
            InboundOperation::TunnelExposureOpenRequest,
            &[DaemonPermission::TunnelManage],
        ),
        (
            InboundOperation::TunnelProvidersListRequest,
            &[DaemonPermission::DaemonRead, DaemonPermission::TunnelManage],
        ),
        (
            InboundOperation::McpServerConfigureRequest,
            &[
                DaemonPermission::TunnelManage,
                DaemonPermission::AccessManage,
            ],
        ),
        (
            InboundOperation::AccessPolicySetRequest,
            &[DaemonPermission::AccessManage],
        ),
        (
            InboundOperation::DirectorySuggestionsRequest,
            &[DaemonPermission::WorkspaceRead],
        ),
        (
            InboundOperation::FetchAgentRequest,
            &[
                DaemonPermission::WorkspaceRead,
                DaemonPermission::HubExecute,
            ],
        ),
        (
            InboundOperation::SendAgentMessageRequest,
            &[
                DaemonPermission::WorkspaceWrite,
                DaemonPermission::HubExecute,
            ],
        ),
        (
            InboundOperation::WorkspaceCreateRequest,
            &[DaemonPermission::WorkspaceManage],
        ),
        (
            InboundOperation::ArchiveWorkspaceRequest,
            &[
                DaemonPermission::WorkspaceManage,
                DaemonPermission::HubExecute,
            ],
        ),
        (
            InboundOperation::ScheduleCreate,
            &[DaemonPermission::AutomationManage],
        ),
        (
            InboundOperation::LoopRun,
            &[DaemonPermission::AutomationManage],
        ),
        (
            InboundOperation::HubExecutionControlRequest,
            &[DaemonPermission::HubExecute],
        ),
        (
            InboundOperation::SessionEventsSetSubscriptionRequest,
            &[
                DaemonPermission::WorkspaceRead,
                DaemonPermission::DaemonRead,
                DaemonPermission::HubExecute,
            ],
        ),
    ];

    for (op, allowed) in cases {
        for perm in ALL_DAEMON_PERMISSIONS {
            let auth = SessionAuthorization::from_permissions([perm]);
            let expected_ok = allowed.contains(&perm);
            let result = svc.check_inbound(&auth, *op);
            assert_eq!(
                result.is_ok(),
                expected_ok,
                "op={op:?} perm={perm:?} expected_ok={expected_ok} got={result:?}"
            );
        }
    }
}

#[test]
fn legacy_status_outbound_branches_on_parsed_status_kind() {
    let svc = AuthorizationService::new();

    let daemon_read = SessionAuthorization::from_permissions([DaemonPermission::DaemonRead]);
    let ws_write = SessionAuthorization::from_permissions([DaemonPermission::WorkspaceWrite]);
    let hub = SessionAuthorization::from_permissions([DaemonPermission::HubExecute]);

    let created = OutboundOperation::Status(LegacyStatusKind::AgentCreated);
    assert!(svc.check_outbound(&daemon_read, created).is_err());
    assert!(svc.check_outbound(&ws_write, created).is_ok());
    assert!(svc.check_outbound(&hub, created).is_ok());

    let create_failed = OutboundOperation::Status(LegacyStatusKind::AgentCreateFailed);
    assert!(svc.check_outbound(&daemon_read, create_failed).is_err());
    assert!(svc.check_outbound(&ws_write, create_failed).is_ok());
    assert!(svc.check_outbound(&hub, create_failed).is_ok());

    let resumed = OutboundOperation::Status(LegacyStatusKind::AgentResumed);
    assert!(svc.check_outbound(&daemon_read, resumed).is_err());
    assert!(svc.check_outbound(&hub, resumed).is_err());
    assert!(svc.check_outbound(&ws_write, resumed).is_ok());

    let other = OutboundOperation::Status(LegacyStatusKind::Other);
    assert!(svc.check_outbound(&daemon_read, other).is_ok());
    assert!(svc.check_outbound(&ws_write, other).is_err());

    // Also verify conversion from parsed protocol enum message
    let msg = SessionOutboundMessage::Daemon(Box::new(DaemonOutbound::Status {
        payload: StatusPayload {
            status: "agent_resumed".to_owned(),
            extra: serde_json::Map::new(),
        },
    }));
    assert!(svc.allows_outbound_message(&ws_write, &msg).is_ok());
    assert!(svc.allows_outbound_message(&hub, &msg).is_err());

    // And inbound message conversion
    let ping_msg = SessionInboundMessage::Daemon(Box::new(DaemonInbound::Ping(
        lyrel_protocol::envelope::SessionPingMessage {
            request_id: "r1".to_owned(),
            client_sent_at: None,
        },
    )));
    assert!(svc.allows_inbound_message(&daemon_read, &ping_msg).is_ok());
    assert!(svc.allows_inbound_message(&ws_write, &ping_msg).is_err());
}

#[test]
fn resource_scoped_grants_restrict_access_to_matching_targets() {
    let svc = AuthorizationService::new();
    let auth = SessionAuthorization::from_grants(vec![
        Grant {
            permission: DaemonPermission::WorkspaceRead,
            scope: GrantScope::Project("prj_alpha".to_owned()),
        },
        Grant {
            permission: DaemonPermission::WorkspaceWrite,
            scope: GrantScope::Workspace("ws_1".to_owned()),
        },
        Grant {
            permission: DaemonPermission::DaemonRead,
            scope: GrantScope::Global,
        },
    ]);

    assert!(
        svc.check_inbound_target(
            &auth,
            InboundOperation::FetchWorkspaceRequest,
            &ResourceTarget::Project {
                project_id: "prj_alpha",
            },
        )
        .is_ok()
    );
    assert!(
        svc.check_inbound_target(
            &auth,
            InboundOperation::FetchWorkspaceRequest,
            &ResourceTarget::Project {
                project_id: "prj_beta",
            },
        )
        .is_err()
    );
    assert!(
        svc.check_inbound_target(
            &auth,
            InboundOperation::SendAgentMessageRequest,
            &ResourceTarget::Workspace {
                workspace_id: "ws_1",
                project_id: Some("prj_alpha"),
            },
        )
        .is_ok()
    );
    assert!(
        svc.check_inbound_target(
            &auth,
            InboundOperation::SendAgentMessageRequest,
            &ResourceTarget::Workspace {
                workspace_id: "ws_2",
                project_id: Some("prj_alpha"),
            },
        )
        .is_err()
    );
    // Global grant matches any target
    assert!(
        svc.check_inbound_target(
            &auth,
            InboundOperation::DaemonGetStatusRequest,
            &ResourceTarget::Global,
        )
        .is_ok()
    );

    assert_eq!(
        svc.required_inbound(InboundOperation::DaemonAuthPasswordSetRequest),
        PermissionRequirement::All(&[
            DaemonPermission::DaemonManage,
            DaemonPermission::AccessManage
        ])
    );
}
