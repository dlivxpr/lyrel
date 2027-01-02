use lyrel_protocol::capabilities::{ALL_SERVER_FEATURE_KEYS, ServerFeatures};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::daemon::{DaemonUsageConfig, DaemonUsageConfigPatch};
use lyrel_protocol::session::mcp_server::{
    MCP_SERVER_PERMISSION_PRESET_ORDER, MCP_SERVER_PERMISSION_PRESETS,
    McpServerAccessChangedPayload, McpServerAccessListResponsePayload, McpServerApproval,
    McpServerApprovalCodesCreateRequest, McpServerApprovalCodesCreateResponsePayload,
    McpServerApprovalDecision, McpServerApprovalsDecideRequest,
    McpServerApprovalsDecideResponsePayload, McpServerAuthKind, McpServerAuthPatch,
    McpServerAuthSettings, McpServerConfigureRequest, McpServerConfigureResponsePayload,
    McpServerCredential, McpServerCredentialsRevokeRequest,
    McpServerCredentialsRevokeResponsePayload, McpServerGetStatusResponsePayload,
    McpServerPermissionPreset, McpServerStatus, McpServerStatusChangedPayload,
    McpServerTokensCreateRequest, McpServerTokensCreateResponsePayload, McpServerTunnelStatus,
    match_mcp_server_permission_preset,
};
use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsage, ProviderUsageBalance, ProviderUsageDetail,
    ProviderUsageListResponsePayload, ProviderUsageStatus, ProviderUsageTone, ProviderUsageUnit,
    ProviderUsageWindow, StatusUsageReportChangedPayload, UsageAccount, UsageEntryReport,
    UsageLastSuccessful, UsageListReportsResponsePayload, UsageListReportsUpdatePayload,
    UsageLoginError, UsageLoginErrorReport, UsageProblem, UsageProviderInstanceRef, UsageRefresh,
    UsageRefreshDeferred, UsageReport, UsageReportEntry,
};
use lyrel_protocol::session::tunnels::{
    NetworkTunnelCreateTicketResponsePayload, TunnelExposure, TunnelExposureChangedPayload,
    TunnelExposureCloseRequest, TunnelExposureCloseResponsePayload, TunnelExposureOpenRequest,
    TunnelExposureOpenResponsePayload, TunnelExposureState, TunnelExposureTarget,
    TunnelExposuresListResponsePayload, TunnelProviderAvailability, TunnelProviderInfo,
    TunnelProvidersListResponsePayload, TunnelStability, WorkspaceScriptTunnel,
};
use lyrel_protocol::session::{
    SessionInboundMessage, SessionOutboundMessage, decode_session_inbound_json,
};
use serde_json::{Value, json};

#[test]
fn mcp_server_configure_tri_state_patch_roundtrips_and_validates() {
    // Omitted nullable fields stay None (unchanged) and omit on re-serialize.
    let omitted: McpServerConfigureRequest =
        serde_json::from_str(r#"{"requestId":"r1","enabled":true}"#).unwrap();
    assert_eq!(omitted.enabled, Some(true));
    assert_eq!(omitted.tunnel_provider_id, None);
    assert_eq!(omitted.public_url, None);
    assert_eq!(omitted.auth, None);
    let omitted_json = serde_json::to_value(&omitted).unwrap();
    assert!(omitted_json.get("tunnelProviderId").is_none());
    assert!(omitted_json.get("publicUrl").is_none());
    assert!(omitted.validate().is_ok());

    // Explicit JSON null decodes to Some(None) (clear) and serializes back to null.
    let cleared: McpServerConfigureRequest = serde_json::from_str(
        r#"{"requestId":"r2","tunnelProviderId":null,"publicUrl":null,"auth":{"bearerTokens":true,"oauth":false,"defaultPermissions":["daemon.read"]}}"#,
    )
    .unwrap();
    assert_eq!(cleared.tunnel_provider_id, Some(None));
    assert_eq!(cleared.public_url, Some(None));
    assert_eq!(
        cleared.auth,
        Some(McpServerAuthPatch {
            bearer_tokens: Some(true),
            oauth: Some(false),
            default_permissions: Some(vec![DaemonPermission::DaemonRead]),
        })
    );
    let cleared_json = serde_json::to_value(&cleared).unwrap();
    assert_eq!(cleared_json["tunnelProviderId"], Value::Null);
    assert_eq!(cleared_json["publicUrl"], Value::Null);
    assert_eq!(
        cleared_json["auth"]["defaultPermissions"],
        json!(["daemon.read"])
    );
    assert!(cleared.validate().is_ok());

    // String values decode to Some(Some(val)) (set).
    let set_vals: McpServerConfigureRequest = serde_json::from_str(
        r#"{"requestId":"r3","tunnelProviderId":"cloudflared","publicUrl":"https://mcp.example.test"}"#,
    )
    .unwrap();
    assert_eq!(
        set_vals.tunnel_provider_id,
        Some(Some("cloudflared".to_owned()))
    );
    assert_eq!(
        set_vals.public_url,
        Some(Some("https://mcp.example.test".to_owned()))
    );
    assert!(set_vals.validate().is_ok());

    // Session dispatcher preserves tri-state semantics on mcp_server.configure.request.
    let session_msg = decode_session_inbound_json(
        r#"{"type":"mcp_server.configure.request","requestId":"r4","tunnelProviderId":null,"publicUrl":"https://mcp.example.test"}"#,
    )
    .unwrap();
    let reencoded = serde_json::to_value(&session_msg).unwrap();
    assert_eq!(reencoded["tunnelProviderId"], Value::Null);
    assert_eq!(reencoded["publicUrl"], "https://mcp.example.test");
    assert!(reencoded.get("enabled").is_none());

    // Validation rejects empty / oversized nullable strings and oversized defaultPermissions.
    assert!(
        McpServerConfigureRequest {
            request_id: "bad".to_owned(),
            enabled: None,
            tunnel_provider_id: Some(Some(String::new())),
            public_url: None,
            auth: None,
        }
        .validate()
        .is_err()
    );
    assert!(
        McpServerConfigureRequest {
            request_id: "bad".to_owned(),
            enabled: None,
            tunnel_provider_id: Some(Some("p".repeat(257))),
            public_url: None,
            auth: None,
        }
        .validate()
        .is_err()
    );
    assert!(
        McpServerConfigureRequest {
            request_id: "bad".to_owned(),
            enabled: None,
            tunnel_provider_id: None,
            public_url: Some(Some(String::new())),
            auth: None,
        }
        .validate()
        .is_err()
    );
    assert!(
        McpServerConfigureRequest {
            request_id: "bad".to_owned(),
            enabled: None,
            tunnel_provider_id: None,
            public_url: Some(Some("u".repeat(2049))),
            auth: None,
        }
        .validate()
        .is_err()
    );
    assert!(
        McpServerConfigureRequest {
            request_id: "bad".to_owned(),
            enabled: None,
            tunnel_provider_id: None,
            public_url: None,
            auth: Some(McpServerAuthPatch {
                bearer_tokens: None,
                oauth: None,
                default_permissions: Some(vec![DaemonPermission::DaemonRead; 33]),
            }),
        }
        .validate()
        .is_err()
    );
}

#[test]
fn mcp_server_inbound_requests_and_presets_validate_and_match() {
    // Permission presets and exact set-equality matcher.
    assert_eq!(
        MCP_SERVER_PERMISSION_PRESET_ORDER,
        &[
            McpServerPermissionPreset::Read,
            McpServerPermissionPreset::Orchestrate,
            McpServerPermissionPreset::Full,
        ]
    );
    assert_eq!(MCP_SERVER_PERMISSION_PRESETS.len(), 3);
    assert_eq!(
        match_mcp_server_permission_preset(&[
            DaemonPermission::WorkspaceRead,
            DaemonPermission::DaemonRead,
        ]),
        Some(McpServerPermissionPreset::Read)
    );
    assert_eq!(
        match_mcp_server_permission_preset(&[
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceWrite,
            DaemonPermission::WorkspaceRead,
        ]),
        Some(McpServerPermissionPreset::Orchestrate)
    );
    assert_eq!(
        match_mcp_server_permission_preset(&[
            DaemonPermission::AutomationManage,
            DaemonPermission::WorkspaceManage,
            DaemonPermission::WorkspaceWrite,
            DaemonPermission::WorkspaceRead,
            DaemonPermission::DaemonRead,
            DaemonPermission::DaemonRead,
        ]),
        Some(McpServerPermissionPreset::Full)
    );
    assert_eq!(match_mcp_server_permission_preset(&[]), None);
    assert_eq!(
        match_mcp_server_permission_preset(&[DaemonPermission::DaemonRead]),
        None
    );
    assert_eq!(
        match_mcp_server_permission_preset(&[
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceRead,
            DaemonPermission::AccessManage,
        ]),
        None
    );

    // Token creation validation (trim, length, NUL byte, permissions).
    let valid_token = McpServerTokensCreateRequest {
        request_id: "t1".to_owned(),
        label: "  Claude Code  ".to_owned(),
        permissions: vec![
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceRead,
        ],
        expires_at: Some("2027-01-01T00:00:00Z".to_owned()),
    };
    assert!(valid_token.validate().is_ok());
    assert!(
        McpServerTokensCreateRequest {
            label: "   ".to_owned(),
            ..valid_token.clone()
        }
        .validate()
        .is_err()
    );
    assert!(
        McpServerTokensCreateRequest {
            label: "bad\0name".to_owned(),
            ..valid_token.clone()
        }
        .validate()
        .is_err()
    );
    assert!(
        McpServerTokensCreateRequest {
            label: "x".repeat(101),
            ..valid_token.clone()
        }
        .validate()
        .is_err()
    );
    assert!(
        McpServerTokensCreateRequest {
            permissions: vec![],
            ..valid_token
        }
        .validate()
        .is_err()
    );

    // Revoke request validation.
    assert!(
        McpServerCredentialsRevokeRequest {
            request_id: "rv1".to_owned(),
            credential_id: "cred-1".to_owned(),
        }
        .validate()
        .is_ok()
    );
    assert!(
        McpServerCredentialsRevokeRequest {
            request_id: "rv2".to_owned(),
            credential_id: String::new(),
        }
        .validate()
        .is_err()
    );

    // Approval decision validation & malformed decision rejection.
    let approve_ok = McpServerApprovalsDecideRequest {
        request_id: "ap1".to_owned(),
        approval_id: "appr-1".to_owned(),
        decision: McpServerApprovalDecision::Approve,
        permissions: Some(vec![DaemonPermission::DaemonRead]),
    };
    assert!(approve_ok.validate().is_ok());
    let approve_missing_perms = McpServerApprovalsDecideRequest {
        permissions: None,
        ..approve_ok.clone()
    };
    assert!(approve_missing_perms.validate().is_err());
    let approve_empty_perms = McpServerApprovalsDecideRequest {
        permissions: Some(vec![]),
        ..approve_ok
    };
    assert!(approve_empty_perms.validate().is_err());
    let deny_ok = McpServerApprovalsDecideRequest {
        request_id: "ap2".to_owned(),
        approval_id: "appr-2".to_owned(),
        decision: McpServerApprovalDecision::Deny,
        permissions: None,
    };
    assert!(deny_ok.validate().is_ok());
    assert!(
        serde_json::from_str::<McpServerApprovalsDecideRequest>(
            r#"{"requestId":"x","approvalId":"a","decision":"maybe"}"#,
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<McpServerTokensCreateRequest>(
            r#"{"requestId":"x","label":"tok","permissions":["not.a.perm"]}"#,
        )
        .is_err()
    );

    // Approval code creation validation.
    assert!(
        McpServerApprovalCodesCreateRequest {
            request_id: "ac1".to_owned(),
            permissions: vec![DaemonPermission::WorkspaceRead],
        }
        .validate()
        .is_ok()
    );
    assert!(
        McpServerApprovalCodesCreateRequest {
            request_id: "ac2".to_owned(),
            permissions: vec![],
        }
        .validate()
        .is_err()
    );
}

#[test]
fn mcp_server_all_9_outbound_payloads_roundtrip() {
    let status = McpServerStatus {
        enabled: true,
        tunnel: Some(McpServerTunnelStatus {
            provider_id: "cloudflared".to_owned(),
            state: TunnelExposureState::Ready,
            url: Some("https://demo.trycloudflare.com".to_owned()),
            stability: Some(TunnelStability::Ephemeral),
            detail: Some("quick tunnel".to_owned()),
            error: None,
        }),
        public_url: Some("https://mcp.example.test".to_owned()),
        mcp_urls: vec![
            "http://127.0.0.1:6789/mcp".to_owned(),
            "https://demo.trycloudflare.com/mcp".to_owned(),
        ],
        auth: McpServerAuthSettings {
            bearer_tokens: true,
            oauth: Some(true),
            default_permissions: vec![],
        },
    };
    let cred = McpServerCredential {
        id: "cred_1".to_owned(),
        label: "Claude Code".to_owned(),
        auth_kind: Some(McpServerAuthKind::Oauth),
        redirect_host: Some("claude.ai".to_owned()),
        permissions: vec![
            DaemonPermission::DaemonRead,
            DaemonPermission::WorkspaceRead,
        ],
        created_at: "2026-12-27T00:00:00Z".to_owned(),
        last_used_at: None,
        expires_at: None,
    };
    let approval = McpServerApproval {
        id: "appr_1".to_owned(),
        client_name: "Claude".to_owned(),
        redirect_host: "claude.ai".to_owned(),
        verification_code: "123-456".to_owned(),
        created_at: "2026-12-27T00:00:00Z".to_owned(),
        expires_at: "2026-12-27T00:03:00Z".to_owned(),
    };

    let get_status = McpServerGetStatusResponsePayload {
        request_id: "r1".to_owned(),
        status: status.clone(),
        subscription_id: Some("sub-1".to_owned()),
    };
    assert_eq!(
        serde_json::from_value::<McpServerGetStatusResponsePayload>(
            serde_json::to_value(&get_status).unwrap()
        )
        .unwrap(),
        get_status
    );

    let status_changed = McpServerStatusChangedPayload {
        subscription_id: "sub-1".to_owned(),
        status: status.clone(),
    };
    assert_eq!(
        serde_json::from_value::<McpServerStatusChangedPayload>(
            serde_json::to_value(&status_changed).unwrap()
        )
        .unwrap(),
        status_changed
    );

    let configured = McpServerConfigureResponsePayload {
        request_id: "r2".to_owned(),
        status,
    };
    assert_eq!(
        serde_json::from_value::<McpServerConfigureResponsePayload>(
            serde_json::to_value(&configured).unwrap()
        )
        .unwrap(),
        configured
    );

    let access_list = McpServerAccessListResponsePayload {
        request_id: "r3".to_owned(),
        credentials: vec![cred.clone()],
        approvals: Some(vec![approval.clone()]),
        subscription_id: Some("sub-2".to_owned()),
    };
    assert_eq!(
        serde_json::from_value::<McpServerAccessListResponsePayload>(
            serde_json::to_value(&access_list).unwrap()
        )
        .unwrap(),
        access_list
    );

    let access_changed = McpServerAccessChangedPayload {
        subscription_id: "sub-2".to_owned(),
        credentials: vec![cred.clone()],
        approvals: Some(vec![approval]),
    };
    assert_eq!(
        serde_json::from_value::<McpServerAccessChangedPayload>(
            serde_json::to_value(&access_changed).unwrap()
        )
        .unwrap(),
        access_changed
    );

    let token_created = McpServerTokensCreateResponsePayload {
        request_id: "r4".to_owned(),
        credential: cred,
        token: "pmcp_0123456789abcdef_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
    };
    assert_eq!(
        serde_json::from_value::<McpServerTokensCreateResponsePayload>(
            serde_json::to_value(&token_created).unwrap()
        )
        .unwrap(),
        token_created
    );

    let revoked = McpServerCredentialsRevokeResponsePayload {
        request_id: "r5".to_owned(),
        credential_id: "cred_1".to_owned(),
        revoked: true,
    };
    assert_eq!(
        serde_json::from_value::<McpServerCredentialsRevokeResponsePayload>(
            serde_json::to_value(&revoked).unwrap()
        )
        .unwrap(),
        revoked
    );

    let decided = McpServerApprovalsDecideResponsePayload {
        request_id: "r6".to_owned(),
        approval_id: "appr_1".to_owned(),
    };
    assert_eq!(
        serde_json::from_value::<McpServerApprovalsDecideResponsePayload>(
            serde_json::to_value(&decided).unwrap()
        )
        .unwrap(),
        decided
    );

    let code_created = McpServerApprovalCodesCreateResponsePayload {
        request_id: "r7".to_owned(),
        code: "ABCDE-FGHJK".to_owned(),
        expires_at: "2026-12-27T00:10:00Z".to_owned(),
    };
    assert_eq!(
        serde_json::from_value::<McpServerApprovalCodesCreateResponsePayload>(
            serde_json::to_value(&code_created).unwrap()
        )
        .unwrap(),
        code_created
    );
}

#[test]
fn tunnels_domain_types_roundtrip_validate_and_reject_malformed() {
    let available = TunnelProviderInfo {
        id: "cloudflared".to_owned(),
        plugin_id: "cloudflared-tunnel".to_owned(),
        label: "Cloudflare Tunnel".to_owned(),
        description: Some("Quick tunnel".to_owned()),
        docs_url: Some("https://developers.cloudflare.com/cloudflare-one/".to_owned()),
        availability: TunnelProviderAvailability::Available {
            detail: Some("2026.1.0".to_owned()),
        },
    };
    let unavailable = TunnelProviderInfo {
        id: "tailscale-funnel".to_owned(),
        plugin_id: "tailscale-funnel".to_owned(),
        label: "Tailscale Funnel".to_owned(),
        description: None,
        docs_url: None,
        availability: TunnelProviderAvailability::Unavailable {
            reason: "Tailscale is not running".to_owned(),
            install_url: Some("https://tailscale.com/download".to_owned()),
            fix_hint: Some("Start Tailscale and enable Funnel".to_owned()),
        },
    };
    let providers_resp = TunnelProvidersListResponsePayload {
        request_id: "tp1".to_owned(),
        providers: vec![available, unavailable],
    };
    let providers_json = serde_json::to_value(&providers_resp).unwrap();
    assert_eq!(
        providers_json["providers"][0]["availability"]["status"],
        "available"
    );
    assert_eq!(
        providers_json["providers"][1]["availability"]["status"],
        "unavailable"
    );
    assert_eq!(
        serde_json::from_value::<TunnelProvidersListResponsePayload>(providers_json).unwrap(),
        providers_resp
    );

    let exposure = TunnelExposure {
        id: "mcp-server".to_owned(),
        provider_id: "tailscale-funnel".to_owned(),
        target: TunnelExposureTarget {
            host: "127.0.0.1".to_owned(),
            port: 41234,
            label: Some("MCP Server".to_owned()),
            slug: Some("paseo-mcp".to_owned()),
        },
        state: TunnelExposureState::Reconnecting,
        url: Some("https://my-host.ts.net".to_owned()),
        stability: Some(TunnelStability::Stable),
        detail: None,
        error: None,
        created_at: "2026-12-27T00:00:00Z".to_owned(),
        updated_at: "2026-12-27T00:01:00Z".to_owned(),
    };
    let script_tunnel = WorkspaceScriptTunnel {
        exposure_id: "exp-1".to_owned(),
        provider_id: "cloudflared".to_owned(),
        state: TunnelExposureState::Error,
        url: None,
        stability: Some(TunnelStability::Ephemeral),
        detail: None,
        error: Some("exited unexpectedly".to_owned()),
    };
    assert_eq!(
        serde_json::from_value::<WorkspaceScriptTunnel>(
            serde_json::to_value(&script_tunnel).unwrap()
        )
        .unwrap(),
        script_tunnel
    );

    let list_resp = TunnelExposuresListResponsePayload {
        request_id: "te1".to_owned(),
        exposures: vec![exposure.clone()],
        subscription_id: Some("sub-t1".to_owned()),
    };
    assert_eq!(
        serde_json::from_value::<TunnelExposuresListResponsePayload>(
            serde_json::to_value(&list_resp).unwrap()
        )
        .unwrap(),
        list_resp
    );
    let changed = TunnelExposureChangedPayload {
        subscription_id: "sub-t1".to_owned(),
        exposure: exposure.clone(),
    };
    assert_eq!(
        serde_json::from_value::<TunnelExposureChangedPayload>(
            serde_json::to_value(&changed).unwrap()
        )
        .unwrap(),
        changed
    );
    let opened = TunnelExposureOpenResponsePayload {
        request_id: "te2".to_owned(),
        exposure,
    };
    assert_eq!(
        serde_json::from_value::<TunnelExposureOpenResponsePayload>(
            serde_json::to_value(&opened).unwrap()
        )
        .unwrap(),
        opened
    );
    let closed = TunnelExposureCloseResponsePayload {
        request_id: "te3".to_owned(),
        exposure_id: "mcp-server".to_owned(),
        closed: true,
    };
    assert_eq!(
        serde_json::from_value::<TunnelExposureCloseResponsePayload>(
            serde_json::to_value(&closed).unwrap()
        )
        .unwrap(),
        closed
    );
    let ticket = NetworkTunnelCreateTicketResponsePayload {
        request_id: "nt1".to_owned(),
        ticket: "tkt_secret".to_owned(),
        expires_at: "2026-12-27T00:01:00.000Z".to_owned(),
        expires_at_ms: 1798329660000,
        ttl_ms: 60_000,
        path: "/ws/network-tunnel".to_owned(),
    };
    assert_eq!(
        serde_json::from_value::<NetworkTunnelCreateTicketResponsePayload>(
            serde_json::to_value(&ticket).unwrap()
        )
        .unwrap(),
        ticket
    );

    // Inbound request validation.
    let valid_open = TunnelExposureOpenRequest {
        request_id: "o1".to_owned(),
        provider_id: "cloudflared".to_owned(),
        host: "127.0.0.1".to_owned(),
        port: 8080,
        id: Some("mcp-server".to_owned()),
        label: Some("MCP Server".to_owned()),
        slug: Some("paseo-mcp".to_owned()),
    };
    assert!(valid_open.validate().is_ok());
    assert!(
        TunnelExposureOpenRequest {
            port: 0,
            ..valid_open.clone()
        }
        .validate()
        .is_err()
    );
    assert!(
        TunnelExposureOpenRequest {
            provider_id: String::new(),
            ..valid_open
        }
        .validate()
        .is_err()
    );
    assert!(
        TunnelExposureCloseRequest {
            request_id: "c1".to_owned(),
            exposure_id: String::new(),
        }
        .validate()
        .is_err()
    );

    // Malformed enum/union rejections.
    assert!(serde_json::from_str::<TunnelStability>(r#""permanent""#).is_err());
    assert!(serde_json::from_str::<TunnelExposureState>(r#""pending""#).is_err());
    assert!(serde_json::from_str::<TunnelProviderAvailability>(r#"{"status":"unknown"}"#).is_err());
}

#[test]
fn providers_usage_domain_types_roundtrip_and_reject_malformed() {
    let available_report = AvailableUsageReport {
        plan_label: Some("Pro".to_owned()),
        observed_at: Some("2026-12-27T00:00:00Z".to_owned()),
        windows: vec![ProviderUsageWindow {
            id: "five_hour".to_owned(),
            label: "5-hour window".to_owned(),
            short_label: Some("5h".to_owned()),
            summary: Some(true),
            used_pct: Some(42.5),
            remaining_pct: Some(57.5),
            resets_at: Some("2026-12-27T04:00:00Z".to_owned()),
            duration_seconds: Some(18_000),
            runs_out_at: None,
            shortfall_pct: None,
            tone: Some(ProviderUsageTone::Ok),
        }],
        balances: Some(vec![ProviderUsageBalance {
            id: "credits".to_owned(),
            label: "Extra usage".to_owned(),
            short_label: Some("extra".to_owned()),
            used: Some(0.0123),
            remaining: Some(9.9877),
            limit: Some(10.0),
            unit: ProviderUsageUnit::Usd,
            resets_at: None,
            tone: Some(ProviderUsageTone::Default),
        }]),
        details: Some(vec![ProviderUsageDetail {
            id: "tier".to_owned(),
            label: "Tier".to_owned(),
            value: "pro".to_owned(),
            tone: None,
        }]),
    };

    let entry = UsageReportEntry {
        id: "claude:default".to_owned(),
        account: UsageAccount {
            label: Some("alice@example.com".to_owned()),
        },
        fetched_at: "2026-12-27T00:05:00Z".to_owned(),
        source_id: "claude".to_owned(),
        source_label: "Claude".to_owned(),
        icon: Some("claude".to_owned()),
        default_enabled: Some(true),
        provider_instances: Some(vec![UsageProviderInstanceRef {
            id: "claude".to_owned(),
            label: "Claude Code".to_owned(),
        }]),
        refresh: Some(UsageRefresh::Automatic),
        report: UsageEntryReport::Error {
            error: "Rate limited by Claude.".to_owned(),
            retry_at: Some("2026-12-27T00:10:00Z".to_owned()),
        },
        successful_at: Some("2026-12-27T00:00:00Z".to_owned()),
        refresh_deferred: Some(UsageRefreshDeferred {
            reason: "rate_limited".to_owned(),
            retry_at: "2026-12-27T00:10:00Z".to_owned(),
        }),
        last_successful: Some(UsageLastSuccessful {
            fetched_at: "2026-12-27T00:00:00Z".to_owned(),
            report: available_report.clone(),
        }),
        login_errors: Some(vec![UsageLoginError {
            harness: "claude-code".to_owned(),
            report: UsageLoginErrorReport::Unavailable {
                problem: UsageProblem::Expired {
                    expires_at: "2026-12-26T23:00:00Z".to_owned(),
                    refreshed_by: Some("claude".to_owned()),
                },
            },
        }]),
    };
    let entry_json = serde_json::to_value(&entry).unwrap();
    assert_eq!(entry_json["report"]["status"], "error");
    assert_eq!(entry_json["refresh"], "automatic");
    assert_eq!(entry_json["refreshDeferred"]["reason"], "rate_limited");
    assert_eq!(entry_json["successfulAt"], "2026-12-27T00:00:00Z");
    assert_eq!(
        entry_json["loginErrors"][0]["report"]["problem"]["kind"],
        "expired"
    );
    assert_eq!(
        serde_json::from_value::<UsageReportEntry>(entry_json).unwrap(),
        entry
    );

    // not_fetched + manual refresh round-trip.
    let manual_entry: UsageReportEntry = serde_json::from_value(json!({
        "id": "antigravity:default",
        "account": {},
        "fetchedAt": "2026-12-27T00:00:00Z",
        "sourceId": "antigravity",
        "sourceLabel": "Antigravity",
        "refresh": "manual",
        "report": { "status": "not_fetched" }
    }))
    .unwrap();
    assert_eq!(manual_entry.refresh, Some(UsageRefresh::Manual));
    assert_eq!(manual_entry.report, UsageEntryReport::NotFetched);

    // Streaming update / final response / status notification / legacy list response.
    let update = UsageListReportsUpdatePayload {
        request_id: "u1".to_owned(),
        report: entry.clone(),
    };
    assert_eq!(
        serde_json::from_value::<UsageListReportsUpdatePayload>(
            serde_json::to_value(&update).unwrap()
        )
        .unwrap(),
        update
    );
    let final_resp = UsageListReportsResponsePayload {
        request_id: "u1".to_owned(),
        error: None,
    };
    assert_eq!(
        serde_json::from_value::<UsageListReportsResponsePayload>(
            serde_json::to_value(&final_resp).unwrap()
        )
        .unwrap(),
        final_resp
    );
    let status_evt = StatusUsageReportChangedPayload {
        status: "usage_report_changed".to_owned(),
        report: entry,
    };
    assert_eq!(
        serde_json::from_value::<StatusUsageReportChangedPayload>(
            serde_json::to_value(&status_evt).unwrap()
        )
        .unwrap(),
        status_evt
    );
    let legacy = ProviderUsageListResponsePayload {
        request_id: "pu1".to_owned(),
        fetched_at: "2026-12-27T00:00:00Z".to_owned(),
        providers: vec![ProviderUsage {
            id: "openrouter-host".to_owned(),
            label: "OpenRouter".to_owned(),
            report: UsageReport::Available(available_report),
        }],
    };
    assert_eq!(
        serde_json::from_value::<ProviderUsageListResponsePayload>(
            serde_json::to_value(&legacy).unwrap()
        )
        .unwrap(),
        legacy
    );

    // UsageProblem variants & ProviderUsageStatus check.
    let rejected = UsageProblem::Rejected {
        status: 401,
        refreshed_by: Some("codex".to_owned()),
    };
    let no_quota = UsageProblem::NoQuota {
        detail: "API key mode has no quota".to_owned(),
    };
    assert_eq!(
        serde_json::from_value::<UsageProblem>(serde_json::to_value(&rejected).unwrap()).unwrap(),
        rejected
    );
    assert_eq!(
        serde_json::from_value::<UsageProblem>(serde_json::to_value(&no_quota).unwrap()).unwrap(),
        no_quota
    );
    assert_eq!(
        serde_json::from_str::<ProviderUsageStatus>(r#""unavailable""#).unwrap(),
        ProviderUsageStatus::Unavailable
    );

    // Host-wide usage.enabled (Check usage) config patch defaults to enabled.
    assert!(DaemonUsageConfig::default().is_enabled());
    assert!(
        DaemonUsageConfig {
            enabled: Some(true)
        }
        .is_enabled()
    );
    assert!(
        !DaemonUsageConfig {
            enabled: Some(false)
        }
        .is_enabled()
    );
    let patch: DaemonUsageConfigPatch =
        serde_json::from_str(r#"{"usage":{"enabled":false}}"#).unwrap();
    assert!(!patch.usage_enabled());
    assert!(DaemonUsageConfigPatch::default().usage_enabled());

    // Malformed enum/union rejections.
    assert!(serde_json::from_str::<UsageRefresh>(r#""polling""#).is_err());
    assert!(serde_json::from_str::<UsageReport>(r#"{"status":"not_fetched"}"#).is_err());
    assert!(serde_json::from_str::<ProviderUsageUnit>(r#""btc""#).is_err());
    assert!(serde_json::from_str::<ProviderUsageTone>(r#""info""#).is_err());
    assert!(serde_json::from_str::<UsageProblem>(r#"{"kind":"mystery"}"#).is_err());
}

#[test]
fn server_features_and_session_sizes_cover_mcp_tunnels_and_usage_contracts() {
    for key in [
        "mcpServer",
        "mcpServerOAuth",
        "usageSetting",
        "usageSources",
        "usageReportUpdates",
        "tunnelProviders",
        "providerUsageList",
    ] {
        assert!(
            ALL_SERVER_FEATURE_KEYS.contains(&key),
            "missing feature key {key}"
        );
    }

    let features = ServerFeatures {
        mcp_server: Some(true),
        mcp_server_oauth: Some(true),
        usage_setting: Some(true),
        usage_sources: Some(true),
        usage_report_updates: Some(true),
        tunnel_providers: Some(true),
        provider_usage_list: Some(true),
        ..Default::default()
    };
    let val = serde_json::to_value(&features).unwrap();
    assert_eq!(val["mcpServer"], true);
    assert_eq!(val["mcpServerOAuth"], true);
    assert_eq!(val["usageSetting"], true);
    assert_eq!(val["usageSources"], true);
    assert_eq!(val["usageReportUpdates"], true);
    assert_eq!(val["tunnelProviders"], true);
    assert_eq!(val["providerUsageList"], true);
    assert_eq!(
        serde_json::from_value::<ServerFeatures>(val).unwrap(),
        features
    );

    assert!(std::mem::size_of::<SessionInboundMessage>() <= 64);
    assert!(std::mem::size_of::<SessionOutboundMessage>() <= 64);
}
