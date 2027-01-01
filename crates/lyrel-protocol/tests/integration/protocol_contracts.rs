use lyrel_protocol::close_codes::{DaemonCloseCode, RelayClientCloseCode};
use lyrel_protocol::limits;
use lyrel_protocol::validation::{
    SkipUnknownVec, WireDecodeError, WireDeserialize, WirePathSegment, decode_wire_json,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SampleEvent {
    KnownItem { id: String },
}

impl WireDeserialize for SampleEvent {
    fn deserialize_wire(value: Value) -> Result<Self, WireDecodeError> {
        let obj = value
            .as_object()
            .ok_or_else(|| WireDecodeError::malformed("expected JSON object"))?;
        let tag = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| WireDecodeError::malformed("missing or non-string 'type' tag"))?;
        if tag != "known_item" {
            return Err(WireDecodeError::unknown_variant(tag));
        }
        serde_json::from_value(value).map_err(|err| WireDecodeError::malformed(err.to_string()))
    }
}

#[test]
fn skip_unknown_vec_prunes_unknown_variants_and_rejects_malformed_items() {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/paseo_v0224_evolution.json")).unwrap();

    let pruned: SkipUnknownVec<SampleEvent> =
        serde_json::from_value(fixture["list_with_unknown_variants"].clone()).unwrap();
    assert_eq!(
        pruned.items(),
        &[
            SampleEvent::KnownItem {
                id: "item-1".to_owned()
            },
            SampleEvent::KnownItem {
                id: "item-2".to_owned()
            },
        ]
    );
    assert_eq!(pruned.skipped().len(), 2);
    assert_eq!(pruned.skipped()[0].index, 1);
    assert_eq!(pruned.skipped()[0].tag.as_deref(), Some("future_item_v99"));
    assert_eq!(
        pruned.skipped()[0].path.segments(),
        &[WirePathSegment::Index(1)]
    );
    assert_eq!(pruned.skipped()[1].index, 3);
    assert_eq!(
        pruned.skipped()[1].tag.as_deref(),
        Some("another_future_item")
    );

    // Round-trip serialization emits only kept items.
    let encoded = serde_json::to_value(&pruned).unwrap();
    assert_eq!(encoded.as_array().unwrap().len(), 2);

    // Known variant missing a required field fails the whole list.
    let err = serde_json::from_value::<SkipUnknownVec<SampleEvent>>(
        fixture["list_with_malformed_known_variant"].clone(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("id"));

    // Missing discriminator tag is malformed, never skipped.
    let err = serde_json::from_value::<SkipUnknownVec<SampleEvent>>(
        fixture["list_with_missing_tag"].clone(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("type"));

    // Single-value decode distinguishes UnknownVariant vs Malformed.
    let unknown_err = decode_wire_json::<SampleEvent>(
        &serde_json::to_string(&fixture["single_unknown_variant"]).unwrap(),
    )
    .unwrap_err();
    assert!(matches!(
        unknown_err,
        WireDecodeError::UnknownVariant { ref tag, .. } if tag == "future_item_v99"
    ));

    let malformed_err = decode_wire_json::<SampleEvent>(
        &serde_json::to_string(&fixture["single_malformed_known_variant"]).unwrap(),
    )
    .unwrap_err();
    assert!(matches!(malformed_err, WireDecodeError::Malformed { .. }));
}

#[test]
fn client_caps_34_and_server_features_159_roundtrip_with_zero_leaked_extras() {
    use lyrel_protocol::capabilities::{
        ALL_CLIENT_CAP_KEYS, ALL_SERVER_FEATURE_KEYS, ClientCapabilities, ServerFeatures,
    };

    assert_eq!(ALL_CLIENT_CAP_KEYS.len(), 34);
    assert_eq!(ALL_SERVER_FEATURE_KEYS.len(), 159);

    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/paseo_v0224_capabilities.json")).unwrap();

    // All 34 CLIENT_CAPS + 2 legacy keys map to typed fields; only the unknown future key lands in extra.
    let client_caps: ClientCapabilities =
        serde_json::from_value(fixture["client_capabilities_all_34_plus_legacy"].clone()).unwrap();
    assert_eq!(client_caps.terminal_chunked_replay, Some(true));
    assert_eq!(client_caps.binary_chunking_v1, Some(true));
    assert_eq!(client_caps.owned_subscriptions, Some(true));
    assert_eq!(client_caps.provider_subagent_archive, Some(true));
    assert_eq!(client_caps.projected_subagent_timeline, Some(true));
    assert_eq!(client_caps.workspace_setup_observation, Some(true));
    assert_eq!(client_caps.plugin_binary_payloads, Some(true));
    assert_eq!(client_caps.workspace_setup_blocked, Some(true));
    assert_eq!(client_caps.agent_active_turn_behaviors, Some(true));
    assert_eq!(client_caps.workspace_waiting_status, Some(true));
    assert_eq!(client_caps.voice, Some(true));
    assert_eq!(client_caps.push_notifications, Some(false));
    assert_eq!(client_caps.extra.len(), 1);
    assert_eq!(client_caps.extra["futureClientCap"], "preserved");

    let client_roundtrip = serde_json::to_value(&client_caps).unwrap();
    for key in ALL_CLIENT_CAP_KEYS {
        assert!(
            client_roundtrip.get(key).is_some(),
            "missing client cap key {key}"
        );
    }

    // All 159 server_info.features keys (incl. 5 kebab-case terminal keys + 3 unemitted optional keys)
    // map to typed fields; only futureServerFeature lands in extra.
    let server_features: ServerFeatures =
        serde_json::from_value(fixture["server_features_all_159"].clone()).unwrap();
    assert_eq!(server_features.terminal_restore_modes, Some(true));
    assert_eq!(server_features.terminal_input_mode_replay, Some(true));
    assert_eq!(server_features.terminal_size_ownership, Some(true));
    assert_eq!(server_features.terminal_palette_ownership, Some(true));
    assert_eq!(server_features.terminal_grapheme_widths, Some(true));
    assert_eq!(server_features.internal_agents, Some(true));
    assert_eq!(server_features.internal_workspaces, Some(true));
    assert_eq!(server_features.agent_turn_identity, Some(true));
    assert_eq!(server_features.extra.len(), 1);
    assert_eq!(server_features.extra["futureServerFeature"], true);

    let server_roundtrip = serde_json::to_value(&server_features).unwrap();
    for key in ALL_SERVER_FEATURE_KEYS {
        assert!(
            server_roundtrip.get(key).is_some(),
            "missing server feature key {key}"
        );
    }
}

#[test]
fn negotiated_session_caps_enforces_locality_routing_and_immutability() {
    use lyrel_protocol::capabilities::{
        ClientCapabilities, HelloRejectionMode, NegotiatedSessionCaps, NegotiationError,
        RouteScope, ServerFeatures, SessionCapsBinding, SourceSocketId, SubscriptionOwnership,
        TerminalReplayMode, TransportLocality,
    };

    let client = ClientCapabilities {
        terminal_chunked_replay: Some(true),
        binary_chunking_v1: Some(true),
        frame_codecs: Some(vec!["deflate-raw".to_owned()]),
        hello_rejection: Some(true),
        evolvable_hello_rejection: Some(true),
        owned_subscriptions: Some(true),
        ..ClientCapabilities::default()
    };
    let server = ServerFeatures {
        binary_chunking_v1: Some(true),
        frame_codecs: Some(vec!["deflate-raw".to_owned()]),
        owned_subscriptions: Some(true),
        terminal_restore_modes: Some(true),
        ..ServerFeatures::default()
    };

    let socket = SourceSocketId(7);
    let local_caps = NegotiatedSessionCaps::negotiate(
        socket,
        TransportLocality::Local,
        &client,
        &server,
        &["deflate-raw"],
        None,
    );
    assert_eq!(local_caps.socket_id(), socket);
    assert_eq!(local_caps.route_scope(), &RouteScope::Direct);
    assert_eq!(local_caps.locality(), TransportLocality::Local);
    // Local skips compression when no explicit override is supplied.
    assert_eq!(local_caps.frame_codec(), None);
    assert!(local_caps.binary_chunking_v1());
    assert_eq!(
        local_caps.hello_rejection_mode(),
        HelloRejectionMode::Evolvable
    );
    assert_eq!(
        local_caps.subscription_ownership(),
        SubscriptionOwnership::Modern
    );
    assert_eq!(
        local_caps.terminal_replay_mode(),
        TerminalReplayMode::Chunked
    );

    // Explicit override enables compression even on local sockets.
    let local_forced = NegotiatedSessionCaps::negotiate(
        socket,
        TransportLocality::Local,
        &client,
        &server,
        &["deflate-raw"],
        Some(true),
    );
    assert_eq!(local_forced.frame_codec(), Some("deflate-raw"));

    // Remote Connected host routed over a local carrier socket negotiates independently.
    let routed = local_caps.negotiate_routed_host(
        "remote-host-1".to_owned(),
        &client,
        &server,
        &["deflate-raw"],
        None,
    );
    assert_eq!(routed.socket_id(), socket);
    assert_eq!(
        routed.route_scope(),
        &RouteScope::HostRoute {
            route_id: "remote-host-1".to_owned()
        }
    );
    assert_eq!(routed.locality(), TransportLocality::Remote);
    assert_eq!(routed.frame_codec(), Some("deflate-raw"));

    // Deterministic codec selection prefers server order.
    let multi_client = ClientCapabilities {
        frame_codecs: Some(vec!["codec-b".to_owned(), "codec-a".to_owned()]),
        hello_rejection: Some(true),
        ..ClientCapabilities::default()
    };
    let multi_server = ServerFeatures {
        frame_codecs: Some(vec!["codec-a".to_owned(), "codec-b".to_owned()]),
        terminal_restore_modes: Some(true),
        ..ServerFeatures::default()
    };
    let remote_multi = NegotiatedSessionCaps::negotiate(
        SourceSocketId(8),
        TransportLocality::Remote,
        &multi_client,
        &multi_server,
        &["codec-b", "codec-a"],
        None,
    );
    assert_eq!(remote_multi.frame_codec(), Some("codec-a"));
    assert_eq!(
        remote_multi.hello_rejection_mode(),
        HelloRejectionMode::Legacy
    );
    assert_eq!(
        remote_multi.subscription_ownership(),
        SubscriptionOwnership::Legacy
    );
    assert_eq!(
        remote_multi.terminal_replay_mode(),
        TerminalReplayMode::Restore
    );

    // Fallback modes when nothing is advertised.
    let bare = NegotiatedSessionCaps::negotiate(
        SourceSocketId(9),
        TransportLocality::Remote,
        &ClientCapabilities::default(),
        &ServerFeatures::default(),
        &["deflate-raw"],
        None,
    );
    assert_eq!(bare.frame_codec(), None);
    assert!(!bare.binary_chunking_v1());
    assert_eq!(bare.hello_rejection_mode(), HelloRejectionMode::CloseOnly);
    assert_eq!(bare.terminal_replay_mode(), TerminalReplayMode::Unsupported);

    // Renegotiation is forbidden once bound to a physical socket.
    let mut binding = SessionCapsBinding::new();
    assert!(binding.get().is_none());
    binding.bind_once(local_caps).unwrap();
    assert_eq!(binding.get().unwrap().socket_id(), socket);
    let err = binding.bind_once(bare).unwrap_err();
    assert_eq!(
        err,
        NegotiationError::AlreadyNegotiated { socket_id: socket }
    );
}

#[test]
fn top_level_envelopes_tunnel_handshake_and_ping_isolation() {
    use lyrel_protocol::envelope::{
        DeviceKeyAlg, HelloRejectedAction, KNOWN_HELLO_REJECTED_REASONS, SessionPingMessage,
        SessionPongMessage, WsClientType, WsInboundEnvelope, WsOutboundEnvelope,
        WsTunnelHandshakeResponse, decode_inbound_envelope, decode_outbound_envelope,
        decode_tunnel_handshake_response,
    };

    assert_eq!(KNOWN_HELLO_REJECTED_REASONS.len(), 10);

    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/paseo_v0224_envelopes.json")).unwrap();

    // Inbound WS keepalive ping carries no payload.
    let ping_json = serde_json::to_string(&fixture["inbound"]["ping"]).unwrap();
    let ping = decode_inbound_envelope(&ping_json).unwrap();
    assert!(matches!(ping, WsInboundEnvelope::Ping));
    assert_eq!(serde_json::to_string(&ping).unwrap(), r#"{"type":"ping"}"#);

    // Inbound hello.
    let hello_json = serde_json::to_string(&fixture["inbound"]["hello"]).unwrap();
    let hello = decode_inbound_envelope(&hello_json).unwrap();
    match hello {
        WsInboundEnvelope::Hello(msg) => {
            assert_eq!(msg.client_id, "client-1");
            assert_eq!(msg.client_type, WsClientType::Browser);
            assert_eq!(msg.protocol_version, 1);
            assert_eq!(msg.device.as_ref().unwrap().alg, DeviceKeyAlg::Ed25519);
            assert_eq!(
                msg.capabilities.as_ref().unwrap().binary_chunking_v1,
                Some(true)
            );
        }
        other => panic!("expected Hello, got {other:?}"),
    }

    // Inbound hello.proof, tunnel_hello, recording_state.
    assert!(matches!(
        decode_inbound_envelope(
            &serde_json::to_string(&fixture["inbound"]["hello_proof"]).unwrap()
        )
        .unwrap(),
        WsInboundEnvelope::HelloProof(_)
    ));
    assert!(matches!(
        decode_inbound_envelope(
            &serde_json::to_string(&fixture["inbound"]["tunnel_hello"]).unwrap()
        )
        .unwrap(),
        WsInboundEnvelope::TunnelHello(_)
    ));
    assert!(matches!(
        decode_inbound_envelope(
            &serde_json::to_string(&fixture["inbound"]["recording_state"]).unwrap()
        )
        .unwrap(),
        WsInboundEnvelope::RecordingState(state) if state.is_recording
    ));

    // Session ping is strictly isolated inside `session` envelope and carries requestId.
    let session_ping_json = serde_json::to_string(&fixture["inbound"]["session_ping"]).unwrap();
    match decode_inbound_envelope(&session_ping_json).unwrap() {
        WsInboundEnvelope::Session { message } => {
            let parsed: SessionPingMessage = serde_json::from_str(message.get()).unwrap();
            assert_eq!(parsed.request_id, "req-ping-1");
            assert_eq!(parsed.client_sent_at, Some(1_700_000_000_000));
        }
        other => panic!("expected Session, got {other:?}"),
    }

    // Outbound WS keepalive pong carries no payload.
    let pong =
        decode_outbound_envelope(&serde_json::to_string(&fixture["outbound"]["pong"]).unwrap())
            .unwrap();
    assert!(matches!(pong, WsOutboundEnvelope::Pong));
    assert_eq!(serde_json::to_string(&pong).unwrap(), r#"{"type":"pong"}"#);

    // Outbound hello.challenge and hello.rejected.
    assert!(matches!(
        decode_outbound_envelope(
            &serde_json::to_string(&fixture["outbound"]["hello_challenge"]).unwrap()
        )
        .unwrap(),
        WsOutboundEnvelope::HelloChallenge(_)
    ));
    match decode_outbound_envelope(
        &serde_json::to_string(&fixture["outbound"]["hello_rejected"]).unwrap(),
    )
    .unwrap()
    {
        WsOutboundEnvelope::HelloRejected(rej) => {
            assert_eq!(rej.reason, "auth_required");
            assert!(matches!(
                rej.action,
                Some(HelloRejectedAction::OpenUrl { .. })
            ));
        }
        other => panic!("expected HelloRejected, got {other:?}"),
    }

    // Session pong is strictly isolated inside `session` envelope.
    match decode_outbound_envelope(
        &serde_json::to_string(&fixture["outbound"]["session_pong"]).unwrap(),
    )
    .unwrap()
    {
        WsOutboundEnvelope::Session { message } => {
            let parsed: SessionPongMessage = serde_json::from_str(message.get()).unwrap();
            assert_eq!(parsed.payload.request_id, "req-ping-1");
            assert_eq!(parsed.payload.server_received_at, 1_700_000_000_010);
            assert_eq!(parsed.payload.server_sent_at, 1_700_000_000_012);
        }
        other => panic!("expected Session, got {other:?}"),
    }

    // Tunnel handshake responses.
    assert!(matches!(
        decode_tunnel_handshake_response(
            &serde_json::to_string(&fixture["tunnel"]["tunnel_ready"]).unwrap()
        )
        .unwrap(),
        WsTunnelHandshakeResponse::TunnelReady(ready)
            if ready.max_frame_payload_bytes == 65_536
    ));
    assert!(matches!(
        decode_tunnel_handshake_response(
            &serde_json::to_string(&fixture["tunnel"]["tunnel_error"]).unwrap()
        )
        .unwrap(),
        WsTunnelHandshakeResponse::TunnelError(err) if err.code == "invalid_ticket"
    ));

    // Unknown top-level tag vs malformed known variant.
    let unknown = decode_inbound_envelope(r#"{"type":"future_envelope"}"#).unwrap_err();
    assert!(matches!(
        unknown,
        WireDecodeError::UnknownVariant { ref tag, .. } if tag == "future_envelope"
    ));
    let malformed = decode_inbound_envelope(r#"{"type":"tunnel_hello"}"#).unwrap_err();
    assert!(matches!(malformed, WireDecodeError::Malformed { .. }));
    let missing_tag = decode_outbound_envelope(r#"{}"#).unwrap_err();
    assert!(matches!(missing_tag, WireDecodeError::Malformed { .. }));
}

#[test]
fn protocol_limits_match_paseo_v0224_and_lyrel_isolation() {
    assert_eq!(limits::WS_PROTOCOL_VERSION, 1);
    assert_eq!(limits::HELLO_TIMEOUT_MS, 15_000);
    assert_eq!(limits::APPLICATION_SOCKET_LEASE_MS, 45_000);
    assert_eq!(limits::APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS, 10_000);

    assert_eq!(limits::MAX_WEBSOCKET_MESSAGE_BYTES, 100 * 1024 * 1024);
    assert_eq!(limits::MAX_RELAY_WEBSOCKET_MESSAGE_BYTES, 32 * 1024 * 1024);
    assert_eq!(limits::MAX_PHYSICAL_SOCKET_BUFFERED_BYTES, 64 * 1024 * 1024);

    assert_eq!(limits::MAX_HOST_ROUTE_ID_BYTES, 256);
    assert_eq!(limits::MAX_HOST_ROUTE_HEADER_BYTES, 259);
    assert_eq!(limits::MAX_ROUTED_PAYLOAD_BYTES, 100 * 1024 * 1024 - 259);
    assert_eq!(
        limits::MAX_HOST_CHANNEL_FRAME_BYTES,
        (32 * 1024 * 1024 - 259) / 6
    );

    assert_eq!(limits::MAX_PLUGIN_FRAME_HEADER_BYTES, 65_794);
    assert_eq!(
        limits::MAX_PLUGIN_PAYLOAD_BYTES,
        100 * 1024 * 1024 - 259 - 65_794
    );

    assert_eq!(limits::DIFF_BATCH_BYTES, 256 * 1024);
    assert_eq!(limits::DEFAULT_FRAME_COMPRESSION_MIN_BYTES, 1024);
    assert_eq!(limits::ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES, 256 * 1024);

    // ADR-0001 isolation defaults (never ~/.paseo or port 6767).
    assert_eq!(limits::LYREL_HOME_ENV, "LYREL_HOME");
    assert_eq!(limits::DEFAULT_LYREL_HOME_DIR_NAME, ".lyrel");
    assert_eq!(limits::DEFAULT_LYREL_DB_NAME, "lyrel.db");
    assert_eq!(limits::DEFAULT_LYREL_PORT, 6789);
}

#[test]
fn close_codes_disambiguate_daemon_and_relay_namespaces() {
    assert_eq!(DaemonCloseCode::ServerShutdown.code(), 1001);
    assert_eq!(DaemonCloseCode::ProtocolError.code(), 1002);
    assert_eq!(DaemonCloseCode::PolicyViolation.code(), 1008);
    assert_eq!(DaemonCloseCode::MessageTooBig.code(), 1009);
    assert_eq!(DaemonCloseCode::InternalError.code(), 1011);
    assert_eq!(DaemonCloseCode::TryAgainLater.code(), 1013);
    assert_eq!(DaemonCloseCode::HelloTimeout.code(), 4001);
    assert_eq!(DaemonCloseCode::InvalidHello.code(), 4002);
    assert_eq!(DaemonCloseCode::IncompatibleProtocol.code(), 4003);
    assert_eq!(DaemonCloseCode::DaemonAuthFailed.code(), 4401);

    assert_eq!(RelayClientCloseCode::ProtectedModeRequired.code(), 1008);
    assert_eq!(RelayClientCloseCode::ProtectedHandshakeFailed.code(), 4002);
    assert_eq!(RelayClientCloseCode::ProtectedRecordFailed.code(), 4003);

    // Overloaded numeric codes resolve to distinct domain semantics by namespace.
    assert_eq!(
        DaemonCloseCode::from_code(4002),
        Some(DaemonCloseCode::InvalidHello)
    );
    assert_eq!(
        RelayClientCloseCode::from_code(4002),
        Some(RelayClientCloseCode::ProtectedHandshakeFailed)
    );
    assert_eq!(
        DaemonCloseCode::from_code(4003),
        Some(DaemonCloseCode::IncompatibleProtocol)
    );
    assert_eq!(
        RelayClientCloseCode::from_code(4003),
        Some(RelayClientCloseCode::ProtectedRecordFailed)
    );
    assert_eq!(DaemonCloseCode::from_code(1000), None);
    assert_eq!(RelayClientCloseCode::from_code(1011), None);
}
