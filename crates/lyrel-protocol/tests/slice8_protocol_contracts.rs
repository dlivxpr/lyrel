use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, PROTECTED_BUILTIN_PLUGIN_IDS, PluginManifestErrorCode, SemVer,
    SemVerReq, is_protected_builtin_plugin_id, parse_plugin_manifest,
};

#[test]
fn plugin_manifest_validates_id_protected_builtins_semver_paths_and_build_argv() {
    assert_eq!(PLUGIN_MANIFEST_FILENAME, "lyrel-plugin.json");
    assert_eq!(PROTECTED_BUILTIN_PLUGIN_IDS.len(), 21);

    let required_protected = [
        // 7 built-in providers
        "antigravity-provider",
        "fx-provider",
        "goose-provider",
        "hermes-provider",
        "hoplite-provider",
        "mistral-vibe-provider",
        "muse-provider",
        // 11 built-in usage sources
        "claude-usage-source",
        "codex-usage-source",
        "copilot-usage-source",
        "cursor-usage-source",
        "grok-usage-source",
        "kimi-usage-source",
        "minimax-usage-source",
        "omp-usage-source",
        "opencode-go-usage-source",
        "openrouter-host-usage-source",
        "zai-usage-source",
        // 2 built-in tunnels
        "cloudflared-tunnel",
        "tailscale-funnel",
        // 1 built-in worktree hook
        "worktree-include",
    ];
    for id in required_protected {
        assert!(
            is_protected_builtin_plugin_id(id),
            "expected built-in ID '{id}' to be protected"
        );
        let raw = format!(
            r#"{{"id":"{id}","version":"1.0.0","lyrel":">=0.1.0 <1.0.0","server":"bin/plugin"}}"#
        );
        let err = parse_plugin_manifest(&raw).unwrap_err();
        assert_eq!(err.code, PluginManifestErrorCode::ProtectedBuiltinId);
    }

    // Valid full manifest round-trips cleanly.
    let valid_json = r#"{
        "id": "acme-hello-plugin",
        "name": "Acme Hello",
        "version": "1.2.3-beta.1+build.4",
        "lyrel": ">=0.1.0 <2.0.0",
        "server": "bin/hello-plugin",
        "client": {
            "entry": "client/index.js",
            "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "apiVersion": "^1.0.0",
            "signed": true
        },
        "build": ["cargo", "build", "--release"],
        "description": "Minimal demo plugin"
    }"#;
    let manifest = parse_plugin_manifest(valid_json).unwrap();
    assert_eq!(manifest.id, "acme-hello-plugin");
    assert_eq!(manifest.version, "1.2.3-beta.1+build.4");
    assert_eq!(
        manifest.build,
        Some(vec![
            "cargo".to_owned(),
            "build".to_owned(),
            "--release".to_owned()
        ])
    );

    // Invalid IDs rejected.
    for bad_id in [
        "",
        "-leading",
        "trailing-",
        "UpperCase",
        "has space",
        "has_underscore",
        "has.dot",
        "plugin:reserved",
        "a/b",
    ] {
        let raw =
            format!(r#"{{"id":"{bad_id}","version":"1.0.0","lyrel":">=0.1.0","server":"bin/p"}}"#);
        let err = parse_plugin_manifest(&raw).unwrap_err();
        assert_eq!(err.code, PluginManifestErrorCode::InvalidId, "id={bad_id}");
    }

    // Overlong ID (65 chars) rejected.
    let long_id = "a".repeat(65);
    let err = parse_plugin_manifest(&format!(
        r#"{{"id":"{long_id}","version":"1.0.0","lyrel":">=0.1.0","server":"bin/p"}}"#
    ))
    .unwrap_err();
    assert_eq!(err.code, PluginManifestErrorCode::InvalidId);

    // SemVer & range matching.
    let v010 = SemVer::parse("0.1.0").unwrap();
    let v025 = SemVer::parse("0.2.5").unwrap();
    let v123 = SemVer::parse("1.2.3").unwrap();
    let v200 = SemVer::parse("2.0.0").unwrap();
    assert!(SemVerReq::parse(">=0.1.0 <1.0.0").unwrap().matches(&v010));
    assert!(SemVerReq::parse(">=0.1.0 <1.0.0").unwrap().matches(&v025));
    assert!(!SemVerReq::parse(">=0.1.0 <1.0.0").unwrap().matches(&v123));
    assert!(SemVerReq::parse("^1.2.0").unwrap().matches(&v123));
    assert!(!SemVerReq::parse("^1.2.0").unwrap().matches(&v200));
    assert!(SemVerReq::parse("^0.2.3").unwrap().matches(&v025));
    assert!(SemVerReq::parse("~1.2.0").unwrap().matches(&v123));
    assert!(
        !SemVerReq::parse("~1.2.0")
            .unwrap()
            .matches(&SemVer::parse("1.3.0").unwrap())
    );
    assert!(SemVerReq::parse("1.*").unwrap().matches(&v123));
    assert!(SemVerReq::parse("=1.2.3 || =2.0.0").unwrap().matches(&v200));

    // Invalid version and lyrel range rejected.
    let err = parse_plugin_manifest(
        r#"{"id":"demo","version":"not-semver","lyrel":">=0.1.0","server":"bin/p"}"#,
    )
    .unwrap_err();
    assert_eq!(err.code, PluginManifestErrorCode::InvalidVersion);

    let err = parse_plugin_manifest(
        r#"{"id":"demo","version":"1.0.0","lyrel":"invalid-range","server":"bin/p"}"#,
    )
    .unwrap_err();
    assert_eq!(err.code, PluginManifestErrorCode::InvalidLyrelRange);

    // Invalid server and client paths rejected (empty, absolute, traversal).
    for bad_path in [
        "",
        "/abs/path",
        "C:\\abs\\path",
        "../escape",
        "a/../../b",
        "\\\\server\\share",
    ] {
        let escaped = serde_json::to_string(bad_path).unwrap();
        let raw =
            format!(r#"{{"id":"demo","version":"1.0.0","lyrel":">=0.1.0","server":{escaped}}}"#);
        let err = parse_plugin_manifest(&raw).unwrap_err();
        assert_eq!(
            err.code,
            PluginManifestErrorCode::InvalidServerEntry,
            "path={bad_path}"
        );
    }

    let err = parse_plugin_manifest(
        r#"{"id":"demo","version":"1.0.0","lyrel":">=0.1.0","server":"bin/p","client":{"entry":"../evil.js"}}"#,
    )
    .unwrap_err();
    assert_eq!(err.code, PluginManifestErrorCode::InvalidClientEntry);

    let err = parse_plugin_manifest(
        r#"{"id":"demo","version":"1.0.0","lyrel":">=0.1.0","server":"bin/p","client":{"entry":"client.js","sha256":"bad"}}"#,
    )
    .unwrap_err();
    assert_eq!(err.code, PluginManifestErrorCode::InvalidClientSha256);

    // Shell string build rejected.
    let err = parse_plugin_manifest(
        r#"{"id":"demo","version":"1.0.0","lyrel":">=0.1.0","server":"bin/p","build":"cargo build --release"}"#,
    )
    .unwrap_err();
    assert_eq!(err.code, PluginManifestErrorCode::BuildShellStringForbidden);

    // Shell wrapper argv rejected.
    for wrapper in [
        r#"["sh","-c","cargo build"]"#,
        r#"["/bin/bash","-c","make"]"#,
        r#"["cmd.exe","/c","build.bat"]"#,
        r#"["powershell","-Command","Write-Host hi"]"#,
        r#"["pwsh.exe","-c","cargo build"]"#,
    ] {
        let raw = format!(
            r#"{{"id":"demo","version":"1.0.0","lyrel":">=0.1.0","server":"bin/p","build":{wrapper}}}"#
        );
        let err = parse_plugin_manifest(&raw).unwrap_err();
        assert_eq!(
            err.code,
            PluginManifestErrorCode::BuildShellWrapperForbidden,
            "wrapper={wrapper}"
        );
    }

    // Empty build argv rejected.
    let err = parse_plugin_manifest(
        r#"{"id":"demo","version":"1.0.0","lyrel":">=0.1.0","server":"bin/p","build":[]}"#,
    )
    .unwrap_err();
    assert_eq!(err.code, PluginManifestErrorCode::InvalidBuildArgv);
}

#[test]
fn plugins_all_22_outbound_typed_payloads_notification_limits_and_features() {
    use lyrel_protocol::capabilities::{ALL_SERVER_FEATURE_KEYS, ServerFeatures};
    use lyrel_protocol::session::plugins::{
        self, MAX_NOTIFICATION_BODY_CHARS, MAX_NOTIFICATION_JSON_BYTES, MAX_NOTIFICATION_KEY_CHARS,
        MAX_NOTIFICATION_TITLE_CHARS, PluginCatalogEntry, PluginCatalogGetResponsePayload,
        PluginClientBundleRef, PluginDirectoryInspectResponsePayload, PluginDirectoryInspection,
        PluginDirectoryInstallResponsePayload, PluginDisableResponsePayload,
        PluginEnableResponsePayload, PluginLifecycleState, PluginListResponsePayload,
        PluginLogEntry, PluginLogLevel, PluginLogsGetResponsePayload, PluginNotificationLevel,
        PluginNotificationPayload, PluginRegistryDetail, PluginRegistryGetResponsePayload,
        PluginRegistryItem, PluginRegistryListResponsePayload, PluginRegistrySummary,
        PluginReloadResponsePayload, PluginRemoveResponsePayload, PluginRpcClosedPayload,
        PluginRpcEventPayload, PluginRpcInvokeResponsePayload, PluginRpcSubscribeResponsePayload,
        PluginSetRequiredResponsePayload, PluginSourceInstallResponsePayload, PluginSourceKind,
        PluginSourceStatus, PluginSourceStatusResponsePayload,
        PluginSourceUpdateApplyResponsePayload, PluginSourceUpdatePreviewResponsePayload,
        PluginSourceUpdateResponsePayload, PluginSummary, PluginUpdateOutcome,
        PluginUpdateProposal, PluginWireError, PluginsOutbound,
    };
    use lyrel_protocol::session::{
        SessionDomain, SessionOutboundMessage, decode_session_outbound_json,
    };
    use lyrel_protocol::validation::WireDecodeError;
    use serde_json::{Value, json};

    for key in [
        "plugins",
        "pluginManagement",
        "pluginRequired",
        "pluginLogs",
        "pluginGitManagement",
        "pluginSourceInstallation",
        "pluginSourceUpdates",
        "pluginRegistry",
        "pluginRegistryScorecards",
        "pluginThemes",
        "pluginSettings",
        "pluginTimelineItems",
        "pluginSubscriptions",
        "pluginNotifications",
        "pluginAuthentication",
        "tunnelProviders",
        "usageSources",
    ] {
        assert!(
            ALL_SERVER_FEATURE_KEYS.contains(&key),
            "missing plugin/auth server feature key '{key}'"
        );
    }
    let features: ServerFeatures = serde_json::from_value(json!({
        "plugins": true,
        "pluginManagement": true,
        "pluginRequired": true,
        "pluginLogs": true,
        "pluginAuthentication": true,
        "pluginNotifications": true,
        "pluginSubscriptions": true
    }))
    .unwrap();
    assert_eq!(features.plugins, Some(true));
    assert_eq!(features.plugin_required, Some(true));
    assert_eq!(features.plugin_authentication, Some(true));

    assert_eq!(plugins::OUTBOUND_TAGS.len(), 22);
    assert_eq!(MAX_NOTIFICATION_TITLE_CHARS, 160);
    assert_eq!(MAX_NOTIFICATION_BODY_CHARS, 500);
    assert_eq!(MAX_NOTIFICATION_KEY_CHARS, 128);
    assert_eq!(MAX_NOTIFICATION_JSON_BYTES, 1024);

    let bundle = PluginClientBundleRef {
        entry: "client/index.js".to_owned(),
        sha256: Some("a".repeat(64)),
        api_version: Some("1.0.0".to_owned()),
        signed: Some(true),
        cached: Some(false),
    };
    let summary = PluginSummary {
        id: "demo-plugin".to_owned(),
        version: "0.1.0".to_owned(),
        name: Some("Demo Plugin".to_owned()),
        description: Some("Hello".to_owned()),
        enabled: true,
        required: false,
        state: PluginLifecycleState::Running,
        source_kind: Some(PluginSourceKind::Directory),
        source: Some("./plugins/demo".to_owned()),
        data_dir: Some("plugin-data/demo-plugin".to_owned()),
        error: None,
        client_bundle: Some(bundle.clone()),
    };
    let err_obj = PluginWireError {
        code: "build_failed".to_owned(),
        message: "build exited 1".to_owned(),
        retryable: Some(false),
    };
    let proposal = PluginUpdateProposal {
        plugin_id: "demo-plugin".to_owned(),
        source: "https://example.com/demo.git".to_owned(),
        current_version: Some("0.1.0".to_owned()),
        target_version: Some("0.2.0".to_owned()),
        current_ref: Some("v0.1.0".to_owned()),
        target_ref: Some("v0.2.0".to_owned()),
        summary: Some("Minor update".to_owned()),
        client_bundle_changed: Some(true),
    };
    let outcome = PluginUpdateOutcome {
        plugin_id: "demo-plugin".to_owned(),
        updated: true,
        previous_version: Some("0.1.0".to_owned()),
        new_version: Some("0.2.0".to_owned()),
        error: None,
    };

    let cases: Vec<PluginsOutbound> = vec![
        PluginsOutbound::CatalogGetResponse {
            payload: PluginCatalogGetResponsePayload {
                request_id: "r1".to_owned(),
                plugins: vec![PluginCatalogEntry {
                    id: "demo-plugin".to_owned(),
                    name: Some("Demo".to_owned()),
                    version: Some("0.1.0".to_owned()),
                    description: None,
                    enabled: true,
                    required: false,
                    state: PluginLifecycleState::Running,
                    icon: None,
                    client_bundle: Some(bundle),
                    settings_schema: None,
                    actions_schema: None,
                    client_contributions: None,
                }],
                cached_bundles: None,
                error: None,
            },
        },
        PluginsOutbound::ListResponse {
            payload: PluginListResponsePayload {
                request_id: "r2".to_owned(),
                plugins: vec![summary.clone()],
                plugins_enabled: Some(true),
                error: None,
            },
        },
        PluginsOutbound::LogsGetResponse {
            payload: PluginLogsGetResponsePayload {
                request_id: "r3".to_owned(),
                plugin_id: "demo-plugin".to_owned(),
                entries: vec![PluginLogEntry {
                    timestamp: "2026-12-27T00:00:00Z".to_owned(),
                    level: PluginLogLevel::Info,
                    message: "started".to_owned(),
                    fields: Some(json!({"pid": 1234})),
                }],
                truncated: Some(false),
                error: None,
            },
        },
        PluginsOutbound::DirectoryInstallResponse {
            payload: PluginDirectoryInstallResponsePayload {
                request_id: "r4".to_owned(),
                plugin: Some(summary.clone()),
                error: None,
            },
        },
        PluginsOutbound::DirectoryInspectResponse {
            payload: PluginDirectoryInspectResponsePayload {
                request_id: "r5".to_owned(),
                inspection: Some(PluginDirectoryInspection {
                    path: "./demo".to_owned(),
                    id: "demo-plugin".to_owned(),
                    version: "0.1.0".to_owned(),
                    name: Some("Demo".to_owned()),
                    description: None,
                    lyrel: ">=0.1.0".to_owned(),
                    server: "bin/demo".to_owned(),
                    has_client: true,
                    has_build: false,
                    overview_markdown: Some("# Demo".to_owned()),
                    permissions: Some(vec!["daemon.read".to_owned()]),
                    warnings: vec![],
                }),
                error: None,
            },
        },
        PluginsOutbound::SourceInstallResponse {
            payload: PluginSourceInstallResponsePayload {
                request_id: "r6".to_owned(),
                plugin: Some(summary.clone()),
                error: None,
            },
        },
        PluginsOutbound::SourceStatusResponse {
            payload: PluginSourceStatusResponsePayload {
                request_id: "r7".to_owned(),
                sources: vec![PluginSourceStatus {
                    plugin_id: "demo-plugin".to_owned(),
                    source_kind: PluginSourceKind::Git,
                    source: "https://example.com/demo.git".to_owned(),
                    current_ref: Some("v0.1.0".to_owned()),
                    latest_ref: Some("v0.2.0".to_owned()),
                    current_version: Some("0.1.0".to_owned()),
                    latest_version: Some("0.2.0".to_owned()),
                    update_available: true,
                    error: None,
                }],
                error: None,
            },
        },
        PluginsOutbound::RegistryListResponse {
            payload: PluginRegistryListResponsePayload {
                request_id: "r8".to_owned(),
                registries: vec![PluginRegistrySummary {
                    id: "local".to_owned(),
                    url: "https://registry.example.test".to_owned(),
                    label: Some("Local".to_owned()),
                    authenticated: true,
                    reachable: Some(true),
                    error: None,
                }],
                error: None,
            },
        },
        PluginsOutbound::RegistryGetResponse {
            payload: PluginRegistryGetResponsePayload {
                request_id: "r9".to_owned(),
                registry: Some(PluginRegistryDetail {
                    id: "local".to_owned(),
                    url: "https://registry.example.test".to_owned(),
                    label: Some("Local".to_owned()),
                    plugins: vec![PluginRegistryItem {
                        id: "demo-plugin".to_owned(),
                        name: Some("Demo".to_owned()),
                        version: "0.2.0".to_owned(),
                        description: Some("Hello".to_owned()),
                        overview_markdown: None,
                        source: Some("https://example.com/demo.git".to_owned()),
                        icon: None,
                        score: Some(0.95),
                    }],
                }),
                error: None,
            },
        },
        PluginsOutbound::SourceUpdateResponse {
            payload: PluginSourceUpdateResponsePayload {
                request_id: "r10".to_owned(),
                updated: vec![outcome.clone()],
                error: None,
            },
        },
        PluginsOutbound::SourceUpdatePreviewResponse {
            payload: PluginSourceUpdatePreviewResponsePayload {
                request_id: "r11".to_owned(),
                proposals: vec![proposal],
                error: None,
            },
        },
        PluginsOutbound::SourceUpdateApplyResponse {
            payload: PluginSourceUpdateApplyResponsePayload {
                request_id: "r12".to_owned(),
                applied: vec![outcome],
                error: None,
            },
        },
        PluginsOutbound::ReloadResponse {
            payload: PluginReloadResponsePayload {
                request_id: "r13".to_owned(),
                plugin_id: "demo-plugin".to_owned(),
                ok: false,
                plugin: Some(summary.clone()),
                error: Some(err_obj),
            },
        },
        PluginsOutbound::EnableResponse {
            payload: PluginEnableResponsePayload {
                request_id: "r14".to_owned(),
                plugin_id: "demo-plugin".to_owned(),
                ok: true,
                plugin: Some(summary.clone()),
                error: None,
            },
        },
        PluginsOutbound::DisableResponse {
            payload: PluginDisableResponsePayload {
                request_id: "r15".to_owned(),
                plugin_id: "demo-plugin".to_owned(),
                ok: true,
                plugin: Some(summary.clone()),
                error: None,
            },
        },
        PluginsOutbound::SetRequiredResponse {
            payload: PluginSetRequiredResponsePayload {
                request_id: "r16".to_owned(),
                plugin_id: "demo-plugin".to_owned(),
                required: true,
                ok: true,
                plugin: Some(summary),
                error: None,
            },
        },
        PluginsOutbound::RemoveResponse {
            payload: PluginRemoveResponsePayload {
                request_id: "r17".to_owned(),
                plugin_id: "demo-plugin".to_owned(),
                removed: true,
                data_retained: Some(true),
                error: None,
            },
        },
        PluginsOutbound::RpcInvokeResponse {
            payload: PluginRpcInvokeResponsePayload {
                request_id: "r18".to_owned(),
                plugin_id: Some("demo-plugin".to_owned()),
                result: Some(json!({"pong": true})),
                binary: Some(false),
                error: None,
            },
        },
        PluginsOutbound::RpcSubscribeResponse {
            payload: PluginRpcSubscribeResponsePayload {
                request_id: "r19".to_owned(),
                subscription_id: Some("sub-1".to_owned()),
                ok: true,
                error: None,
            },
        },
        PluginsOutbound::RpcEvent {
            payload: PluginRpcEventPayload {
                subscription_id: "sub-1".to_owned(),
                data: Some(json!({"tick": 1})),
                seq: Some(0),
            },
        },
        PluginsOutbound::RpcClosed {
            payload: PluginRpcClosedPayload {
                subscription_id: "sub-1".to_owned(),
                reason: Some("permission_revoked".to_owned()),
                code: Some("revoked".to_owned()),
                message: Some("Access denied".to_owned()),
            },
        },
        PluginsOutbound::Notification {
            payload: PluginNotificationPayload {
                plugin_id: "demo-plugin".to_owned(),
                title: "Ready".to_owned(),
                body: Some("Plugin initialized".to_owned()),
                key: Some("init".to_owned()),
                level: Some(PluginNotificationLevel::Success),
                open: Some(json!({"screen": "home"})),
                data: Some(json!({"ok": true})),
                timestamp: Some("2026-12-27T00:00:00Z".to_owned()),
            },
        },
    ];

    assert_eq!(cases.len(), 22);
    for (msg, expected_tag) in cases.iter().zip(plugins::OUTBOUND_TAGS.iter()) {
        assert_eq!(msg.wire_type(), *expected_tag);
        let raw_val = serde_json::to_value(msg).unwrap();
        assert_eq!(raw_val["type"], *expected_tag);
        assert!(raw_val.get("payload").is_some_and(Value::is_object));
        let raw = serde_json::to_string(&raw_val).unwrap();
        let decoded = decode_session_outbound_json(&raw).unwrap();
        assert_eq!(decoded.domain(), SessionDomain::Plugins);
        match decoded {
            SessionOutboundMessage::Plugins(inner) => assert_eq!(*inner, *msg),
            other => panic!("unexpected domain: {other:?}"),
        }
    }

    // Minimal Paseo v0.22.4 notification fixture shape remains valid.
    let notif = PluginNotificationPayload {
        plugin_id: "demo-plugin".to_owned(),
        title: "Ready".to_owned(),
        body: None,
        key: None,
        level: None,
        open: None,
        data: None,
        timestamp: None,
    };
    assert!(notif.validate().is_ok());

    // Notification limit enforcement.
    assert!(
        PluginNotificationPayload {
            title: "x".repeat(161),
            ..notif.clone()
        }
        .validate()
        .is_err()
    );
    assert!(
        PluginNotificationPayload {
            body: Some("b".repeat(501)),
            ..notif.clone()
        }
        .validate()
        .is_err()
    );
    assert!(
        PluginNotificationPayload {
            key: Some("k".repeat(129)),
            ..notif.clone()
        }
        .validate()
        .is_err()
    );
    assert!(
        PluginNotificationPayload {
            data: Some(json!({"blob": "d".repeat(1024)})),
            ..notif
        }
        .validate()
        .is_err()
    );

    // Malformed payloads rejected.
    for bad in [
        r#"{"type":"plugin.list.response","payload":{"requestId":"r1","plugins":[{"id":"p","version":"1","enabled":true,"required":false,"state":"bogus"}]}}"#,
        r#"{"type":"plugin.rpc.closed","payload":{"reason":"no_sub_id"}}"#,
        r#"{"type":"plugin.notification","payload":{"pluginId":"p"}}"#,
    ] {
        let err = decode_session_outbound_json(bad).unwrap_err();
        assert!(
            matches!(err, WireDecodeError::Malformed { .. }),
            "expected Malformed for {bad}, got {err:?}"
        );
    }
}

#[test]
fn authentication_all_9_outbound_typed_payloads_roundtrip_and_reject_malformed() {
    use lyrel_protocol::session::authentication::{
        self, AuthenticationAttempt, AuthenticationAttemptState,
        AuthenticationAttemptUpdatePayload, AuthenticationCancelResponsePayload,
        AuthenticationDisconnectResponsePayload, AuthenticationInputResponsePayload,
        AuthenticationListSourcesResponsePayload, AuthenticationMethod, AuthenticationMethodKind,
        AuthenticationObserveAttemptResponsePayload, AuthenticationOutbound, AuthenticationPrompt,
        AuthenticationPromptKind, AuthenticationRevokeResponsePayload, AuthenticationSource,
        AuthenticationSourceStatus, AuthenticationSourcesUpdatePayload,
        AuthenticationStartResponsePayload, AuthenticationWireError,
    };
    use lyrel_protocol::session::{
        SessionDomain, SessionOutboundMessage, decode_session_outbound_json,
    };
    use lyrel_protocol::validation::WireDecodeError;
    use serde_json::Value;

    assert_eq!(authentication::OUTBOUND_TAGS.len(), 9);

    let source = AuthenticationSource {
        id: "acme-sso".to_owned(),
        plugin_id: "acme-auth".to_owned(),
        label: "Acme SSO".to_owned(),
        status: AuthenticationSourceStatus::Connected,
        description: Some("Corporate identity provider".to_owned()),
        account_label: Some("alice@acme.test".to_owned()),
        methods: vec![AuthenticationMethod {
            id: "device".to_owned(),
            label: "Device Code".to_owned(),
            kind: AuthenticationMethodKind::DeviceCode,
            description: None,
            requires_local_client: Some(false),
        }],
        updated_at: Some("2026-12-27T00:00:00Z".to_owned()),
    };
    let attempt = AuthenticationAttempt {
        id: "att-1".to_owned(),
        state: AuthenticationAttemptState::Waiting,
        source_id: Some("acme-sso".to_owned()),
        method_id: Some("device".to_owned()),
        prompt: Some(AuthenticationPrompt {
            id: "prompt-1".to_owned(),
            kind: AuthenticationPromptKind::Code,
            label: "Enter code".to_owned(),
            message: Some("Visit the URL and confirm".to_owned()),
            url: Some("https://auth.acme.test/device".to_owned()),
            user_code: Some("ABCD-1234".to_owned()),
            placeholder: None,
            expires_at: Some("2026-12-27T00:10:00Z".to_owned()),
        }),
        message: None,
        error: None,
        updated_at: Some("2026-12-27T00:00:01Z".to_owned()),
    };
    let auth_err = AuthenticationWireError {
        code: "cancelled".to_owned(),
        message: "user cancelled".to_owned(),
        retryable: Some(true),
    };

    let cases: Vec<AuthenticationOutbound> = vec![
        AuthenticationOutbound::ListSourcesResponse {
            payload: AuthenticationListSourcesResponsePayload {
                request_id: "a1".to_owned(),
                sources: vec![source.clone()],
                subscription_id: Some("sub-auth-1".to_owned()),
                error: None,
            },
        },
        AuthenticationOutbound::StartResponse {
            payload: AuthenticationStartResponsePayload {
                request_id: "a2".to_owned(),
                attempt: Some(attempt.clone()),
                error: None,
            },
        },
        AuthenticationOutbound::ObserveAttemptResponse {
            payload: AuthenticationObserveAttemptResponsePayload {
                request_id: "a3".to_owned(),
                attempt: Some(attempt.clone()),
                subscription_id: Some("sub-att-1".to_owned()),
                error: None,
            },
        },
        AuthenticationOutbound::InputResponse {
            payload: AuthenticationInputResponsePayload {
                request_id: "a4".to_owned(),
                attempt_id: "att-1".to_owned(),
                accepted: true,
                attempt: Some(attempt.clone()),
                error: None,
            },
        },
        AuthenticationOutbound::CancelResponse {
            payload: AuthenticationCancelResponsePayload {
                request_id: "a5".to_owned(),
                attempt_id: "att-1".to_owned(),
                cancelled: true,
                error: Some(auth_err),
            },
        },
        AuthenticationOutbound::DisconnectResponse {
            payload: AuthenticationDisconnectResponsePayload {
                request_id: "a6".to_owned(),
                source_id: "acme-sso".to_owned(),
                disconnected: true,
                error: None,
            },
        },
        AuthenticationOutbound::RevokeResponse {
            payload: AuthenticationRevokeResponsePayload {
                request_id: "a7".to_owned(),
                source_id: "acme-sso".to_owned(),
                revoked: true,
                error: None,
            },
        },
        AuthenticationOutbound::SourcesUpdate {
            payload: AuthenticationSourcesUpdatePayload {
                subscription_id: Some("sub-auth-1".to_owned()),
                sources: vec![source],
            },
        },
        AuthenticationOutbound::AttemptUpdate {
            payload: AuthenticationAttemptUpdatePayload {
                subscription_id: Some("sub-att-1".to_owned()),
                attempt,
            },
        },
    ];

    assert_eq!(cases.len(), 9);
    for (msg, expected_tag) in cases.iter().zip(authentication::OUTBOUND_TAGS.iter()) {
        assert_eq!(msg.wire_type(), *expected_tag);
        let raw_val = serde_json::to_value(msg).unwrap();
        assert_eq!(raw_val["type"], *expected_tag);
        assert!(raw_val.get("payload").is_some_and(Value::is_object));
        let raw = serde_json::to_string(&raw_val).unwrap();
        let decoded = decode_session_outbound_json(&raw).unwrap();
        assert_eq!(decoded.domain(), SessionDomain::Authentication);
        match decoded {
            SessionOutboundMessage::Authentication(inner) => assert_eq!(*inner, *msg),
            other => panic!("unexpected domain: {other:?}"),
        }
    }

    // Minimal Paseo v0.22.4 fixture payload decodes cleanly.
    let minimal = decode_session_outbound_json(
        r#"{"type":"authentication.attempt.update","payload":{"attempt":{"id":"att-1","state":"waiting"}}}"#,
    )
    .unwrap();
    assert_eq!(minimal.wire_type(), "authentication.attempt.update");

    // Malformed payloads rejected.
    for bad in [
        r#"{"type":"authentication.attempt.update","payload":{"attempt":{"id":"att-1","state":"bogus"}}}"#,
        r#"{"type":"authentication.list_sources.response","payload":{"requestId":"a1","sources":[{"id":"s","pluginId":"p","label":"S","status":"weird","methods":[]}]}}"#,
        r#"{"type":"authentication.revoke.response","payload":{"requestId":"a7","sourceId":"s"}}"#,
    ] {
        let err = decode_session_outbound_json(bad).unwrap_err();
        assert!(
            matches!(err, WireDecodeError::Malformed { .. }),
            "expected Malformed for {bad}, got {err:?}"
        );
    }
}

#[test]
fn manifest_validates_https_homepage_and_rejects_exe_shell_wrappers() {
    use lyrel_protocol::plugin_manifest::{PluginManifestErrorCode, parse_plugin_manifest};

    let make = |homepage: Option<&str>, build: Option<&[&str]>| {
        let mut obj = serde_json::json!({
            "id": "demo-plugin",
            "version": "1.0.0",
            "lyrel": ">=0.1.0",
            "server": "bin/server"
        });
        if let Some(hp) = homepage {
            obj["homepage"] = serde_json::json!(hp);
        }
        if let Some(argv) = build {
            obj["build"] = serde_json::json!(argv);
        }
        serde_json::to_string(&obj).unwrap()
    };

    assert!(parse_plugin_manifest(&make(Some("https://docs.lyrel.dev/plugin"), None)).is_ok());

    for bad_hp in [
        "http://insecure.example.com",
        "javascript:alert(1)",
        "/relative/path",
        "./local",
        "https://example.com/\nctrl",
        "https://",
    ] {
        let err = parse_plugin_manifest(&make(Some(bad_hp), None)).unwrap_err();
        assert_eq!(
            err.code,
            PluginManifestErrorCode::InvalidHomepage,
            "expected InvalidHomepage for '{bad_hp}', got {err:?}"
        );
    }

    for wrapper in [
        "sh.exe",
        "bash.exe",
        "zsh.exe",
        "dash.exe",
        "ash.exe",
        "fish.exe",
        r"C:\tools\bash.exe",
    ] {
        let err =
            parse_plugin_manifest(&make(None, Some(&[wrapper, "-c", "echo hi"]))).unwrap_err();
        assert_eq!(
            err.code,
            PluginManifestErrorCode::BuildShellWrapperForbidden,
            "expected BuildShellWrapperForbidden for '{wrapper}', got {err:?}"
        );
    }
}
