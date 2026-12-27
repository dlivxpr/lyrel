use lyrel_protocol::connection_offer::{
    ConnectionOffer, ConnectionOfferErrorCode, MinimumSecurityMode, decode_offer_fragment_payload,
    encode_connection_offer, is_relay_preimage_route_id, is_reserved_relay_route_id,
    parse_connection_offer, parse_connection_offer_from_url,
};
use serde_json::json;

const VALID_ROUTE_ID: &str = "rt-2nrmx77olntinarpfhkhs7win5pheswrd3tjcup6foc3uqkiz4dq";

#[test]
fn connection_offer_v2_and_v3_roundtrip_and_force_protected_security() {
    assert!(is_relay_preimage_route_id(VALID_ROUTE_ID));
    assert!(is_reserved_relay_route_id("RT-something"));
    assert!(!is_reserved_relay_route_id("srv_123"));

    let v2 = ConnectionOffer::new_v2(
        "srv_legacy",
        "pubkey_b64_val",
        "relay.paseo.sh:443",
        Some(true),
        Some("inv_token_v2".to_owned()),
    )
    .unwrap();
    assert_eq!(v2.minimum_security_mode(), MinimumSecurityMode::Protected);
    let encoded_v2 = encode_connection_offer(&v2).unwrap();
    assert!(!encoded_v2.contains('='));
    let raw_v2 = decode_offer_fragment_payload(&encoded_v2).unwrap();
    assert_eq!(raw_v2["v"], 2);
    assert_eq!(raw_v2["minimumSecurityMode"], "protected");
    assert_eq!(raw_v2["invite"], "inv_token_v2");
    assert_eq!(parse_connection_offer(&raw_v2).unwrap(), v2);
    assert_eq!(
        parse_connection_offer_from_url(&format!("https://app.paseo.sh/#offer={encoded_v2}"))
            .unwrap(),
        Some(v2.clone())
    );

    let v3 = ConnectionOffer::new_v3(
        "srv_123",
        "pubkey_b64_val",
        "relay.paseo.sh:443",
        Some(true),
        VALID_ROUTE_ID,
        Some("inv_token_v3".to_owned()),
    )
    .unwrap();
    let encoded_v3 = encode_connection_offer(&v3).unwrap();
    let raw_v3 = decode_offer_fragment_payload(&encoded_v3).unwrap();
    assert_eq!(raw_v3["v"], 3);
    assert_eq!(raw_v3["relay"]["routeId"], VALID_ROUTE_ID);
    assert_eq!(raw_v3["minimumSecurityMode"], "protected");
    assert_eq!(
        parse_connection_offer_from_url(&format!("lyrel://pair#offer={encoded_v3}")).unwrap(),
        Some(v3.clone())
    );
    assert_eq!(
        parse_connection_offer_from_url(&format!("paseo://pair#offer={encoded_v3}")).unwrap(),
        Some(v3)
    );

    // Extra forward-compat relay fields are ignored without failing parse.
    let with_extra = json!({
        "v": 2,
        "serverId": "srv_extra",
        "daemonPublicKeyB64": "pk",
        "relay": { "endpoint": "relay.example.com:443", "useTls": true, "futureField": "ok" },
        "minimumSecurityMode": "protected",
    });
    let parsed = parse_connection_offer(&with_extra).unwrap();
    assert_eq!(parsed.server_id(), "srv_extra");
    assert_eq!(parsed.use_tls(), Some(true));

    // URL without offer fragment returns Ok(None).
    assert_eq!(
        parse_connection_offer_from_url("https://app.paseo.sh/pair").unwrap(),
        None
    );
}

#[test]
fn connection_offer_rejects_downgrade_legacy_bad_route_id_and_bad_url() {
    // Missing minimumSecurityMode is rejected (no silent legacy downgrade).
    let missing_security = json!({
        "v": 2,
        "serverId": "srv_1",
        "daemonPublicKeyB64": "pk",
        "relay": { "endpoint": "relay.paseo.sh:443" },
    });
    assert_eq!(
        parse_connection_offer(&missing_security).unwrap_err().code,
        ConnectionOfferErrorCode::ProtectedSecurityRequired
    );

    // Non-protected security modes are rejected.
    for bad_mode in ["legacy", "none", "open", ""] {
        let downgrade = json!({
            "v": 2,
            "serverId": "srv_1",
            "daemonPublicKeyB64": "pk",
            "relay": { "endpoint": "relay.paseo.sh:443" },
            "minimumSecurityMode": bad_mode,
        });
        assert_eq!(
            parse_connection_offer(&downgrade).unwrap_err().code,
            ConnectionOfferErrorCode::ProtectedSecurityRequired,
            "expected downgrade rejection for {bad_mode:?}"
        );
    }

    // Unsupported version rejected.
    let bad_ver = json!({
        "v": 1,
        "serverId": "srv_1",
        "daemonPublicKeyB64": "pk",
        "relay": { "endpoint": "relay.paseo.sh:443" },
        "minimumSecurityMode": "protected",
    });
    assert_eq!(
        parse_connection_offer(&bad_ver).unwrap_err().code,
        ConnectionOfferErrorCode::UnsupportedVersion
    );

    // Invalid v3 routeIds rejected.
    let upper = format!("rt-{}", "A".repeat(52));
    let short = format!("rt-{}", "a".repeat(51));
    for bad_route in [
        "",
        "srv_not_a_route",
        "rt-bad",
        upper.as_str(),
        short.as_str(),
    ] {
        let err = ConnectionOffer::new_v3(
            "srv_1",
            "pk",
            "relay.paseo.sh:443",
            Some(true),
            bad_route,
            None,
        )
        .unwrap_err();
        assert_eq!(err.code, ConnectionOfferErrorCode::InvalidRouteId);
    }

    // Illegal URL schemes and path traversal rejected.
    for bad_url in [
        "javascript:alert(1)#offer=abc",
        "file:///etc/passwd#offer=abc",
        "data:text/html,hi#offer=abc",
        "http://evil.example.com/#offer=abc",
        "https://app.lyrel.dev/../../secret#offer=abc",
        "https://app.lyrel.dev/%2e%2e/secret#offer=abc",
        "lyrel://app/index.html#offer=abc",
        "lyrel://pair/extra#offer=abc",
        "paseo://pair/../evil#offer=abc",
    ] {
        assert!(
            parse_connection_offer_from_url(bad_url).is_err(),
            "expected rejection for {bad_url}"
        );
    }

    // Invalid base64url (padding, invalid char, invalid UTF-8) rejected.
    assert!(decode_offer_fragment_payload("not+valid/b64=").is_err());
    assert!(decode_offer_fragment_payload("__8").is_err()); // [0xff, 0xff] invalid UTF-8
}

#[test]
fn invite_links_compose_and_parse_app_relay_and_direct_with_loopback_and_unspecified_filtering() {
    use lyrel_protocol::invite_links::{
        DirectEndpoint, ParsedPairingLink, RelayRole, build_relay_websocket_url,
        compose_invite_links, is_loopback_host, is_unspecified_host, parse_pairing_link,
        parse_relay_connection_uri, serialize_relay_connection_uri,
    };

    let offer =
        ConnectionOffer::new_v2("srv_test", "pubkey", "relay.paseo.sh:443", Some(true), None)
            .unwrap();
    let encoded_offer = encode_connection_offer(&offer).unwrap();
    let relay_pairing_url = format!("https://app.paseo.sh/#offer={encoded_offer}");

    let links = compose_invite_links(
        "tok",
        Some(&relay_pairing_url),
        Some(&DirectEndpoint {
            host_port: "100.64.0.7:6789".to_owned(),
            use_tls: false,
        }),
    )
    .unwrap();

    let app_url = links.app.as_deref().unwrap();
    assert!(app_url.starts_with("https://app.paseo.sh/#offer="));
    let parsed_app = parse_connection_offer_from_url(app_url).unwrap().unwrap();
    assert_eq!(parsed_app.invite(), Some("tok"));
    assert_eq!(
        parsed_app.minimum_security_mode(),
        MinimumSecurityMode::Protected
    );

    let relay_url = links.relay.as_deref().unwrap();
    assert!(relay_url.starts_with("relay://relay.paseo.sh:443/srv_test?"));
    assert!(relay_url.contains("security=protected"));
    assert!(relay_url.contains("invite=tok"));
    let parsed_relay = parse_relay_connection_uri(relay_url).unwrap();
    assert_eq!(parsed_relay.offer.invite(), Some("tok"));
    assert_eq!(parsed_relay.offer.endpoint(), "relay.paseo.sh:443");
    assert_eq!(parsed_relay.offer.use_tls(), Some(true));
    assert_eq!(
        serialize_relay_connection_uri(&parsed_relay).unwrap(),
        relay_url
    );

    assert_eq!(
        links.direct.as_deref(),
        Some("tcp://100.64.0.7:6789?invite=tok")
    );

    // TLS direct link & IPv6 direct link.
    let tls_links = compose_invite_links(
        "tok",
        None,
        Some(&DirectEndpoint {
            host_port: "daemon.example.org:443".to_owned(),
            use_tls: true,
        }),
    )
    .unwrap();
    assert_eq!(
        tls_links.direct.as_deref(),
        Some("tcp://daemon.example.org:443?ssl=true&invite=tok")
    );
    let ipv6_links = compose_invite_links(
        "tok",
        None,
        Some(&DirectEndpoint {
            host_port: "[2001:db8::7]:6789".to_owned(),
            use_tls: false,
        }),
    )
    .unwrap();
    assert_eq!(
        ipv6_links.direct.as_deref(),
        Some("tcp://[2001:db8::7]:6789?invite=tok")
    );

    // Loopback, unspecified (0.0.0.0 / :: / ::ffff:0:0), and invalid endpoints are omitted.
    assert!(is_loopback_host("localhost"));
    assert!(is_loopback_host("sub.localhost"));
    assert!(is_loopback_host("127.0.0.1"));
    assert!(is_loopback_host("::1"));
    assert!(is_loopback_host("::ffff:127.0.0.1"));
    assert!(is_unspecified_host("0.0.0.0"));
    assert!(is_unspecified_host("::"));
    assert!(is_unspecified_host("0:0:0:0:0:0:0:0"));
    assert!(is_unspecified_host("::ffff:0.0.0.0"));
    assert!(is_unspecified_host("::ffff:0:0"));
    assert!(!is_loopback_host("100.64.0.7"));
    assert!(!is_unspecified_host("2001:db8::7"));

    for omitted in [
        "127.0.0.1:6789",
        "localhost:6789",
        "foo.localhost:6789",
        "[::1]:6789",
        "0.0.0.0:6789",
        "[::]:6789",
        "[0:0:0:0:0:0:0:0]:6789",
        "[::ffff:127.0.0.1]:6789",
        "[::ffff:0.0.0.0]:6789",
        "[::ffff:0:0]:6789",
        "/run/lyrel.sock",
        "2001:db8::7:6789",
    ] {
        let out = compose_invite_links(
            "tok",
            None,
            Some(&DirectEndpoint {
                host_port: omitted.to_owned(),
                use_tls: false,
            }),
        )
        .unwrap();
        assert_eq!(
            out.direct, None,
            "expected direct link omitted for {omitted}"
        );
    }

    // Pairing URL without #offer= yields no relay links.
    let no_frag = compose_invite_links("tok", Some("https://app.paseo.sh/"), None).unwrap();
    assert_eq!(no_frag.app, None);
    assert_eq!(no_frag.relay, None);

    // Unified pairing link parser accepts lyrel://, paseo://, https://, relay://, tcp://.
    let v3 = ConnectionOffer::new_v3(
        "srv_v3",
        "pk3",
        "relay.example.com:8443",
        Some(true),
        VALID_ROUTE_ID,
        Some("inv3".to_owned()),
    )
    .unwrap();
    let v3_encoded = encode_connection_offer(&v3).unwrap();
    match parse_pairing_link(&format!("lyrel://pair#offer={v3_encoded}")).unwrap() {
        ParsedPairingLink::Offer { scheme, offer } => {
            assert_eq!(scheme, "lyrel");
            assert_eq!(offer, v3);
        }
        other => panic!("expected Offer, got {other:?}"),
    }
    match parse_pairing_link(&format!("paseo://pair#offer={v3_encoded}")).unwrap() {
        ParsedPairingLink::Offer { scheme, offer } => {
            assert_eq!(scheme, "paseo");
            assert_eq!(offer, v3);
        }
        other => panic!("expected Offer, got {other:?}"),
    }
    let relay_v3 =
        serialize_relay_connection_uri(&lyrel_protocol::invite_links::RelayConnectionUri {
            offer: v3.clone(),
            password: None,
        })
        .unwrap();
    let encoded_relay_v3 = lyrel_protocol::connection_offer::percent_encode_component(&relay_v3);
    match parse_pairing_link(&format!("lyrel://pair#connect={encoded_relay_v3}")).unwrap() {
        ParsedPairingLink::Relay { offer, password } => {
            assert_eq!(offer, v3);
            assert_eq!(password, None);
        }
        other => panic!("expected Relay, got {other:?}"),
    }
    match parse_pairing_link("tcp://100.64.0.7:6789?ssl=true&invite=tok").unwrap() {
        ParsedPairingLink::Direct(uri) => {
            assert_eq!(uri.host, "100.64.0.7");
            assert_eq!(uri.port, 6789);
            assert!(uri.use_tls);
            assert_eq!(uri.invite.as_deref(), Some("tok"));
        }
        other => panic!("expected Direct, got {other:?}"),
    }

    // Relay WebSocket URL builder uses routeId when present.
    assert_eq!(
        build_relay_websocket_url(
            "relay.paseo.sh:443",
            true,
            "srv_v3",
            Some(VALID_ROUTE_ID),
            RelayRole::Client,
            None,
            None,
        )
        .unwrap(),
        format!("wss://relay.paseo.sh:443/ws?serverId={VALID_ROUTE_ID}&role=client&v=2")
    );
    assert_eq!(
        build_relay_websocket_url(
            "relay.paseo.sh:443",
            true,
            "srv_v2",
            None,
            RelayRole::Server,
            Some("conn-1"),
            Some("2"),
        )
        .unwrap(),
        "wss://relay.paseo.sh:443/ws?serverId=srv_v2&role=server&v=2&connectionId=conn-1"
    );

    // Reject missing/downgraded security, duplicates, userinfo, traversal, and bad schemes.
    for bad in [
        "relay://relay.paseo.sh:443/srv_1?key=pk", // missing security=protected
        "relay://relay.paseo.sh:443/srv_1?key=pk&security=legacy",
        "relay://relay.paseo.sh:443/srv_1?key=pk&security=protected&security=protected",
        "relay://relay.paseo.sh:443/srv_1?key=pk&security=protected&invite=a&invite=b",
        "relay://relay.paseo.sh:443/srv_1?key=pk&security=protected&route=rt-bad",
        "relay://user:pass@relay.paseo.sh:443/srv_1?key=pk&security=protected",
        "relay://relay.paseo.sh:443/a%2fb?key=pk&security=protected",
        "relay://relay.paseo.sh:443/..?key=pk&security=protected",
        "tcp://user:pass@100.64.0.7:6789?invite=tok",
        "tcp://100.64.0.7:6789/../../etc/passwd?invite=tok",
        "tcp://100.64.0.7:6789?invite=a&invite=b",
        "ftp://example.com/pair#offer=abc",
        "javascript:alert(1)",
        "lyrel://evil/pair#offer=abc",
        "paseo://pair/../hack#offer=abc",
        "http://evil.example.com/#offer=abc",
    ] {
        assert!(
            parse_pairing_link(bad).is_err(),
            "expected rejection for {bad}"
        );
    }
}

#[test]
fn connected_host_contracts_and_routed_source_id_roundtrip_and_validate() {
    use lyrel_protocol::envelope::DaemonPermission;
    use lyrel_protocol::session::hosts_hub::{
        HostAddInput, HostDirectory, HostDirectorySelf, HostErrorCode, HostErrorDetail, HostSource,
        HostStatus, HostSummary, HostUpdatePatch, HostsLinkAckRequest, HostsLinkOpenRequest,
        HostsLinkOpenResponsePayload, HostsRouteCloseCode, HostsRouteClosedPayload,
        HostsRouteFramePayload, HostsRouteFrameRequest, HostsRouteOpenRequest,
        HostsRouteOpenResponsePayload, MAX_HOST_CONNECTION_BYTES, MAX_HOST_LINK_CHANNELS,
        MAX_HOST_ROUTED_SESSIONS_PER_CALLER, RoutedSourceId, RoutedSourceIdError,
        format_routed_source_id, parse_routed_source_id, validate_host_link_ack_request,
        validate_host_link_open_request, validate_host_route_frame_request,
        validate_host_route_open_request,
    };
    use std::collections::BTreeMap;

    assert_eq!(MAX_HOST_CONNECTION_BYTES, 16 * 1024);
    assert_eq!(MAX_HOST_LINK_CHANNELS, 128);
    assert_eq!(MAX_HOST_ROUTED_SESSIONS_PER_CALLER, 32);

    // Identity conflict classification matches Paseo connected-hosts codes.
    assert!(HostErrorCode::ServerIdMismatch.is_identity_conflict());
    assert!(HostErrorCode::SelfHost.is_identity_conflict());
    assert!(HostErrorCode::DuplicateHost.is_identity_conflict());
    assert!(!HostErrorCode::HostOffline.is_identity_conflict());
    assert!(!HostErrorCode::PermissionDenied.is_identity_conflict());

    // HostAddInput validation.
    let mut metadata = BTreeMap::new();
    metadata.insert("region".to_owned(), "us-west".to_owned());
    let add = HostAddInput {
        connection: "tcp://100.64.0.7:6789".to_owned(),
        label: Some("Build Box".to_owned()),
        metadata: Some(metadata.clone()),
        source_key: Some("manual:build-box".to_owned()),
    };
    assert!(add.validate().is_ok());
    let bad_add = HostAddInput {
        connection: String::new(),
        label: None,
        metadata: None,
        source_key: None,
    };
    assert!(bad_add.validate().is_err());
    let oversized_add = HostAddInput {
        connection: "a".repeat(MAX_HOST_CONNECTION_BYTES + 1),
        label: None,
        metadata: None,
        source_key: None,
    };
    assert!(oversized_add.validate().is_err());

    // HostUpdatePatch distinguishes null vs omitted label, and replaceIdentity requires connection.
    let clear_label: HostUpdatePatch = serde_json::from_str(r#"{"label":null}"#).unwrap();
    assert_eq!(clear_label.label, Some(None));
    assert!(clear_label.validate().is_ok());

    let omitted_label: HostUpdatePatch = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
    assert_eq!(omitted_label.label, None);
    assert_eq!(omitted_label.enabled, Some(false));
    assert!(omitted_label.validate().is_ok());

    let bad_replace: HostUpdatePatch = serde_json::from_str(r#"{"replaceIdentity":true}"#).unwrap();
    assert!(bad_replace.validate().is_err());

    let valid_replace: HostUpdatePatch =
        serde_json::from_str(r#"{"replaceIdentity":true,"connection":"tcp://100.64.0.8:6789"}"#)
            .unwrap();
    assert!(valid_replace.validate().is_ok());

    // HostSummary & HostDirectory wire JSON round-trip.
    let summary = HostSummary {
        registration_id: "reg_1".to_owned(),
        server_id: Some("srv_b".to_owned()),
        label: Some("Remote B".to_owned()),
        source: HostSource {
            id: "principal-a".to_owned(),
            key: "k1".to_owned(),
        },
        metadata,
        enabled: true,
        status: HostStatus::Error,
        target_description: "tcp://100.64.0.7:6789".to_owned(),
        last_online_at: Some("2026-12-27T00:00:00Z".to_owned()),
        next_retry_at: None,
        error: Some(HostErrorDetail {
            code: "server_id_mismatch".to_owned(),
            message: "Daemon identity changed".to_owned(),
        }),
        version: Some("0.22.4".to_owned()),
        permissions: Some(vec![DaemonPermission::WorkspaceRead]),
        connected_at: None,
    };
    assert_eq!(
        summary.error.as_ref().unwrap().typed_code(),
        Some(HostErrorCode::ServerIdMismatch)
    );
    let dir = HostDirectory {
        self_info: HostDirectorySelf {
            server_id: "srv_a".to_owned(),
            label: "Local A".to_owned(),
        },
        hosts: vec![summary],
    };
    let dir_json = serde_json::to_value(&dir).unwrap();
    assert_eq!(dir_json["self"]["serverId"], "srv_a");
    assert_eq!(dir_json["hosts"][0]["status"], "error");
    assert_eq!(
        serde_json::from_value::<HostDirectory>(dir_json).unwrap(),
        dir
    );

    // Link/route response & event payloads.
    let link_resp = HostsLinkOpenResponsePayload {
        request_id: "req-1".to_owned(),
        route_id: "rt-link-1".to_owned(),
        flow_control: Some(true),
    };
    assert_eq!(
        serde_json::from_value::<HostsLinkOpenResponsePayload>(
            serde_json::to_value(&link_resp).unwrap()
        )
        .unwrap(),
        link_resp
    );
    let route_open_resp = HostsRouteOpenResponsePayload {
        request_id: "req-2".to_owned(),
        route_id: "rt-1".to_owned(),
    };
    assert_eq!(
        serde_json::from_value::<HostsRouteOpenResponsePayload>(
            serde_json::to_value(&route_open_resp).unwrap()
        )
        .unwrap(),
        route_open_resp
    );
    let route_frame = HostsRouteFramePayload {
        subscription_id: "sub-1".to_owned(),
        data: r#"{"type":"ping"}"#.to_owned(),
        binary: false,
    };
    assert!(route_frame.validate().is_ok());
    assert!(
        HostsRouteFramePayload {
            binary: true,
            ..route_frame.clone()
        }
        .validate()
        .is_err()
    );
    let route_closed = HostsRouteClosedPayload {
        subscription_id: "sub-1".to_owned(),
        code: HostsRouteCloseCode::PermissionDenied.as_str().to_owned(),
        message: "Denied".to_owned(),
    };
    assert_eq!(
        route_closed.typed_code(),
        Some(HostsRouteCloseCode::PermissionDenied)
    );

    // Request validators enforce constraints.
    assert!(
        validate_host_link_open_request(&HostsLinkOpenRequest {
            request_id: "r1".to_owned(),
            channel_id: "ch-1".to_owned(),
            flow_control: Some(true),
        })
        .is_ok()
    );
    assert!(
        validate_host_link_open_request(&HostsLinkOpenRequest {
            request_id: "r1".to_owned(),
            channel_id: String::new(),
            flow_control: None,
        })
        .is_err()
    );
    assert!(
        validate_host_link_ack_request(&HostsLinkAckRequest {
            route_id: "rt-1".to_owned(),
            sequence: 0,
        })
        .is_err()
    );
    assert!(
        validate_host_route_open_request(&HostsRouteOpenRequest {
            request_id: "r2".to_owned(),
            server_id: "srv_b".to_owned(),
            scope_id: "scope-1".to_owned(),
        })
        .is_ok()
    );
    assert!(
        validate_host_route_frame_request(&HostsRouteFrameRequest {
            route_id: "rt-1".to_owned(),
            data: "hello".to_owned(),
            binary: true,
        })
        .is_err()
    );

    // Percent-encoded provenance qualified name: route:<principal>:<serverId>:<producer>.
    let formatted = format_routed_source_id("acct:alice/1", "srv:b%2", "cli worker").unwrap();
    assert_eq!(formatted, "route:acct%3Aalice%2F1:srv%3Ab%252:cli%20worker");
    let parsed = parse_routed_source_id(&formatted).unwrap();
    assert_eq!(
        parsed,
        RoutedSourceId {
            principal_id: "acct:alice/1".to_owned(),
            server_id: "srv:b%2".to_owned(),
            producer_id: "cli worker".to_owned(),
        }
    );

    // Reject malformed provenance IDs.
    assert!(matches!(
        format_routed_source_id("", "srv", "prod"),
        Err(RoutedSourceIdError::EmptyComponent)
    ));
    assert!(matches!(
        format_routed_source_id("p\0", "srv", "prod"),
        Err(RoutedSourceIdError::InvalidComponent)
    ));
    for bad in [
        "direct:a:b:c",
        "route:a:b",
        "route:a:b:c:d",
        "route::b:c",
        "route:a:%ZZ:c",
        "route:a:%2:c",
        "route:a:%FF:c",
        "route:a:b%00:c",
    ] {
        assert!(
            parse_routed_source_id(bad).is_err(),
            "expected rejection for {bad}"
        );
    }
}

#[test]
fn hub_contracts_close_codes_and_network_tunnel_golden_vectors() {
    use bytes::Bytes;
    use lyrel_protocol::binary::network_tunnel::{
        NETWORK_TUNNEL_MAX_CLOSE_MESSAGE_BYTES, NETWORK_TUNNEL_MAX_HOST_BYTES,
        NETWORK_TUNNEL_MAX_PING_PAYLOAD_BYTES, NetworkTunnelCloseReason,
        NetworkTunnelCodecErrorCode, NetworkTunnelFrame, decode_network_tunnel_frame,
        encode_network_tunnel_frame,
    };
    use lyrel_protocol::close_codes::{
        DaemonCloseCode, HUB_CLOSE_CODE_FORBIDDEN, HUB_PERMISSION_MISMATCH_REASON,
        RelayClientCloseCode,
    };
    use lyrel_protocol::envelope::DaemonPermission;
    use lyrel_protocol::session::hosts_hub::{
        HubExecutionAgentCreateError, HubExecutionAgentValidationIssue, HubExecutionControlAction,
        HubExecutionControlResponsePayload, HubManagementDaemonDisconnectResponsePayload,
        HubRelationshipState, HubRelationshipStatus, validate_hub_permissions_update,
    };

    // Hub relationship status round-trip.
    let status = HubRelationshipStatus {
        state: HubRelationshipState::Reconnecting,
        daemon_id: Some("dmn_123".to_owned()),
        hub_origin: Some("https://hub.example.org".to_owned()),
        permissions: vec![DaemonPermission::HubExecute],
        connected_at: Some("2026-12-27T00:00:00Z".to_owned()),
        last_error: Some("mismatch".to_owned()),
    };
    let status_json = serde_json::to_value(&status).unwrap();
    assert_eq!(status_json["state"], "reconnecting");
    assert_eq!(status_json["permissions"], json!(["hub.execute"]));
    assert_eq!(
        serde_json::from_value::<HubRelationshipStatus>(status_json).unwrap(),
        status
    );

    let disconnect = HubManagementDaemonDisconnectResponsePayload {
        request_id: "req-d".to_owned(),
        status: HubRelationshipStatus {
            state: HubRelationshipState::NotConnected,
            daemon_id: None,
            hub_origin: None,
            permissions: vec![],
            connected_at: None,
            last_error: None,
        },
        warning: Some("offline".to_owned()),
    };
    assert_eq!(
        serde_json::from_value::<HubManagementDaemonDisconnectResponsePayload>(
            serde_json::to_value(&disconnect).unwrap()
        )
        .unwrap(),
        disconnect
    );

    // Hub execution control & typed errors.
    let ctrl = HubExecutionControlResponsePayload {
        request_id: "req-c".to_owned(),
        execution_id: "exec-1".to_owned(),
        action: HubExecutionControlAction::Interrupt,
        success: true,
        error: None,
    };
    let ctrl_json = serde_json::to_value(&ctrl).unwrap();
    assert_eq!(ctrl_json["action"], "interrupt");
    assert_eq!(
        serde_json::from_value::<HubExecutionControlResponsePayload>(ctrl_json).unwrap(),
        ctrl
    );

    let create_err = HubExecutionAgentCreateError::ProviderOptionsInvalid {
        provider: "claude".to_owned(),
        issues: vec![HubExecutionAgentValidationIssue {
            path: vec![json!("model")],
            message: "unsupported".to_owned(),
        }],
        message: "invalid options".to_owned(),
    };
    let err_json = serde_json::to_value(&create_err).unwrap();
    assert_eq!(err_json["code"], "provider_options_invalid");
    assert_eq!(
        serde_json::from_value::<HubExecutionAgentCreateError>(err_json).unwrap(),
        create_err
    );

    // Hub permission update rejects overlapping grant & revoke or unknown permission strings.
    assert!(validate_hub_permissions_update(&["hub.execute".to_owned()], &[]).is_ok());
    assert!(
        validate_hub_permissions_update(&["hub.execute".to_owned()], &["hub.execute".to_owned()])
            .is_err()
    );
    assert!(validate_hub_permissions_update(&["unknown.perm".to_owned()], &[]).is_err());

    // Split close-code namespaces + Hub 4403 constants.
    assert_eq!(DaemonCloseCode::PolicyViolation.code(), 1008);
    assert_eq!(DaemonCloseCode::InternalError.code(), 1011);
    assert_eq!(DaemonCloseCode::DaemonAuthFailed.code(), 4401);
    assert_eq!(RelayClientCloseCode::ProtectedModeRequired.code(), 1008);
    assert_eq!(RelayClientCloseCode::ProtectedHandshakeFailed.code(), 4002);
    assert_eq!(RelayClientCloseCode::ProtectedRecordFailed.code(), 4003);
    assert_eq!(DaemonCloseCode::from_code(4403), None);
    assert_eq!(HUB_CLOSE_CODE_FORBIDDEN, 4403);
    assert_eq!(
        HUB_PERMISSION_MISMATCH_REASON,
        "daemon session permissions do not match enrollment"
    );

    // Network tunnel 16-byte BE golden wire vector: Open(stream=1, host="a", port=443).
    let golden_open: [u8; 21] = [
        0x01, // version = 1
        0x01, // frameType = Open (1)
        0x00, 0x00, // flags = 0
        0x00, 0x00, 0x00, 0x01, // streamId = 1
        0x00, 0x00, 0x00, 0x05, // payloadLength = 5 (port:2 + hostLen:2 + "a":1)
        0x00, 0x00, 0x00, 0x00, // reserved = 0
        0x01, 0xbb, // port = 443
        0x00, 0x01, // hostLen = 1
        b'a', // host = "a"
    ];
    let frame = NetworkTunnelFrame::Open {
        stream_id: 1,
        host: "a".to_owned(),
        port: 443,
        flags: 0,
    };
    assert_eq!(
        &encode_network_tunnel_frame(&frame).unwrap()[..],
        &golden_open
    );
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&golden_open)).unwrap(),
        frame
    );

    // Additional malformed edge cases for network tunnel.
    assert_eq!(
        encode_network_tunnel_frame(&NetworkTunnelFrame::Open {
            stream_id: 1,
            host: "a".to_owned(),
            port: 0,
            flags: 0,
        })
        .unwrap_err()
        .code,
        NetworkTunnelCodecErrorCode::InvalidPayload
    );
    assert_eq!(
        encode_network_tunnel_frame(&NetworkTunnelFrame::Open {
            stream_id: 1,
            host: "h".repeat(NETWORK_TUNNEL_MAX_HOST_BYTES + 1),
            port: 80,
            flags: 0,
        })
        .unwrap_err()
        .code,
        NetworkTunnelCodecErrorCode::InvalidPayload
    );
    assert_eq!(
        encode_network_tunnel_frame(&NetworkTunnelFrame::Close {
            stream_id: 1,
            reason: NetworkTunnelCloseReason::PolicyDenied,
            message: Some("x".repeat(NETWORK_TUNNEL_MAX_CLOSE_MESSAGE_BYTES + 1)),
            flags: 0,
        })
        .unwrap_err()
        .code,
        NetworkTunnelCodecErrorCode::PayloadTooLarge
    );
    assert_eq!(
        encode_network_tunnel_frame(&NetworkTunnelFrame::Ping {
            payload: Bytes::from(vec![0u8; NETWORK_TUNNEL_MAX_PING_PAYLOAD_BYTES + 1]),
            flags: 0,
        })
        .unwrap_err()
        .code,
        NetworkTunnelCodecErrorCode::PayloadTooLarge
    );
    // Unknown Close reason code (99).
    let bad_close_reason: [u8; 18] = [
        0x01, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 99,
    ];
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&bad_close_reason))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::InvalidPayload
    );
    // HalfClose with non-empty payload.
    let bad_half_close: [u8; 17] = [
        0x01, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x42,
    ];
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&bad_half_close))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::InvalidPayload
    );
}
