use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::error::CryptoErrorCode;
use lyrel_crypto::noise::{NoiseHandshake, NoiseKeyPair};
use lyrel_crypto::secure_channel::{
    ClientHandshake, DaemonHandshake, DecodedApplicationFrame, NOISE_PROLOGUE, NegotiatedParams,
    PARAM_FLAG_BINARY_CIPHERTEXT, PARAMS_VERSION, PROTECTED_ENVELOPE_VERSION,
    REHANDSHAKE_MISMATCH_CLOSE_REASON, REHANDSHAKE_REJECTION_CODE, RetryOutcome, decode_params,
    encode_params, outbound_wire_byte_length,
};
use serde_json::{Value, json};

fn make_keys() -> (NoiseKeyPair, NoiseKeyPair, NoiseKeyPair) {
    (
        NoiseKeyPair::from_secret_bytes([0x10; 32]), // daemon static
        NoiseKeyPair::from_secret_bytes([0x20; 32]), // client ephemeral
        NoiseKeyPair::from_secret_bytes([0x30; 32]), // daemon ephemeral
    )
}

#[test]
fn handshake_params_encoding_and_reserved_flag_rejection() {
    assert_eq!(
        encode_params(NegotiatedParams {
            binary_ciphertext: true
        }),
        [PARAMS_VERSION, PARAM_FLAG_BINARY_CIPHERTEXT]
    );
    assert_eq!(
        encode_params(NegotiatedParams {
            binary_ciphertext: false
        }),
        [PARAMS_VERSION, 0x00]
    );
    assert_eq!(
        decode_params(&[0x01, 0x01]).unwrap(),
        NegotiatedParams {
            binary_ciphertext: true
        }
    );
    assert_eq!(
        decode_params(&[0x01, 0x00]).unwrap(),
        NegotiatedParams {
            binary_ciphertext: false
        }
    );
    assert_eq!(
        decode_params(&[0x01]).unwrap_err().code(),
        CryptoErrorCode::InvalidParamsPayload
    );
    assert_eq!(
        decode_params(&[0x01, 0x01, 0x00]).unwrap_err().code(),
        CryptoErrorCode::InvalidParamsPayload
    );
    assert_eq!(
        decode_params(&[0x02, 0x00]).unwrap_err().code(),
        CryptoErrorCode::UnsupportedParamsVersion
    );
    // Any reserved bit (0x02, 0x04, 0x80, 0xFE) must fail.
    for bad_flag in [0x02u8, 0x04, 0x08, 0x80, 0xfe, 0xff] {
        assert_eq!(
            decode_params(&[0x01, bad_flag]).unwrap_err().code(),
            CryptoErrorCode::ReservedParamFlagSet,
            "reserved flag 0x{bad_flag:02x} must be rejected"
        );
    }
}

#[test]
fn full_protected_channel_round_trip_and_no_legacy_fallback() {
    let (daemon_static, client_eph, daemon_eph) = make_keys();
    let (client_hs, hello_json) = ClientHandshake::start(
        *daemon_static.public_key(),
        client_eph,
        NegotiatedParams {
            binary_ciphertext: true,
        },
    )
    .expect("client start");

    let hello_val: Value = serde_json::from_str(&hello_json).unwrap();
    assert_eq!(hello_val["type"], "e2ee_hello");
    assert_eq!(hello_val["protected"]["v"], PROTECTED_ENVELOPE_VERSION);
    assert!(
        hello_val.get("key").is_none(),
        "must not emit legacy box key"
    );

    let (mut daemon_ch, ready_json) =
        DaemonHandshake::accept_hello(daemon_static, daemon_eph, &hello_json)
            .expect("daemon accept");
    let mut client_ch = client_hs.accept_ready(&ready_json).expect("client accept");

    assert!(client_ch.is_open());
    assert!(daemon_ch.is_open());
    assert!(client_ch.params().binary_ciphertext);
    assert!(daemon_ch.params().binary_ciphertext);

    let wire_text = client_ch.encrypt_text("ping from lyrel").unwrap();
    assert_eq!(
        daemon_ch.decrypt_frame(&wire_text).unwrap(),
        DecodedApplicationFrame::Text("ping from lyrel".to_owned())
    );
    let wire_bin = daemon_ch.encrypt_binary(&[1, 2, 3, 4]).unwrap();
    assert_eq!(
        client_ch.decrypt_frame(&wire_bin).unwrap(),
        DecodedApplicationFrame::Binary(vec![1, 2, 3, 4])
    );

    assert_eq!(outbound_wire_byte_length(10, true).unwrap(), 34);
    assert_eq!(outbound_wire_byte_length(10, false).unwrap(), 48);

    // Debug output must never leak keys.
    let dbg_client = format!("{client_ch:?}");
    let dbg_daemon = format!("{daemon_ch:?}");
    assert!(dbg_client.contains("redacted"));
    assert!(dbg_daemon.contains("redacted"));
}

#[test]
fn ignores_unauthenticated_outer_capabilities_and_rejects_offer_expansion() {
    let (daemon_static, client_eph, daemon_eph) = make_keys();
    let (client_hs, hello_json) = ClientHandshake::start(
        *daemon_static.public_key(),
        client_eph,
        NegotiatedParams {
            binary_ciphertext: false,
        },
    )
    .unwrap();

    // Attacker injects outer `capabilities: { binaryCiphertext: true }` on hello.
    let mut tampered_hello: Value = serde_json::from_str(&hello_json).unwrap();
    tampered_hello["capabilities"] = json!({ "binaryCiphertext": true });
    let tampered_hello_json = serde_json::to_string(&tampered_hello).unwrap();

    let (daemon_ch, ready_json) = DaemonHandshake::accept_hello(
        daemon_static.clone(),
        daemon_eph.clone(),
        &tampered_hello_json,
    )
    .unwrap();
    assert!(
        !daemon_ch.params().binary_ciphertext,
        "outer capabilities must be ignored"
    );

    // Attacker injects outer `capabilities: { binaryCiphertext: true }` on ready.
    let mut tampered_ready: Value = serde_json::from_str(&ready_json).unwrap();
    tampered_ready["capabilities"] = json!({ "binaryCiphertext": true });
    let tampered_ready_json = serde_json::to_string(&tampered_ready).unwrap();

    let client_ch = client_hs.accept_ready(&tampered_ready_json).unwrap();
    assert!(
        !client_ch.params().binary_ciphertext,
        "outer capabilities on ready must be ignored"
    );

    // Malicious responder expands offer inside the authenticated Noise payload.
    let (client_hs2, hello_json2) = ClientHandshake::start(
        *daemon_static.public_key(),
        NoiseKeyPair::from_secret_bytes([0x21; 32]),
        NegotiatedParams {
            binary_ciphertext: false,
        },
    )
    .unwrap();
    let hello_val2: Value = serde_json::from_str(&hello_json2).unwrap();
    let msg1 = STANDARD
        .decode(hello_val2["protected"]["message"].as_str().unwrap())
        .unwrap();
    let mut evil_resp = NoiseHandshake::new_responder(daemon_static, NOISE_PROLOGUE, daemon_eph);
    let _offered = decode_params(&evil_resp.read_message(&msg1).unwrap()).unwrap();
    let expanded_msg2 = evil_resp
        .write_message(&encode_params(NegotiatedParams {
            binary_ciphertext: true,
        }))
        .unwrap();
    let evil_ready = json!({
        "type": "e2ee_ready",
        "protected": {
            "v": 1,
            "message": STANDARD.encode(expanded_msg2),
        }
    })
    .to_string();
    let err = client_hs2.accept_ready(&evil_ready).unwrap_err();
    assert_eq!(err.code(), CryptoErrorCode::UnofferedParameter);
}

#[test]
fn retry_cache_resends_cached_ready_without_resetting_nonces_and_rejects_mismatch_with_1008() {
    let (daemon_static, client_eph, daemon_eph) = make_keys();
    let (client_hs, hello_json) = ClientHandshake::start(
        *daemon_static.public_key(),
        client_eph,
        NegotiatedParams {
            binary_ciphertext: true,
        },
    )
    .unwrap();
    let (mut daemon_ch, ready_json) =
        DaemonHandshake::accept_hello(daemon_static.clone(), daemon_eph.clone(), &hello_json)
            .unwrap();
    let mut client_ch = client_hs.accept_ready(&ready_json).unwrap();

    // Advance transport counters with real traffic.
    let w0 = client_ch.encrypt_text("first").unwrap();
    assert_eq!(
        daemon_ch.decrypt_frame(&w0).unwrap(),
        DecodedApplicationFrame::Text("first".to_owned())
    );
    let w1 = daemon_ch.encrypt_text("reply").unwrap();
    assert_eq!(
        client_ch.decrypt_frame(&w1).unwrap(),
        DecodedApplicationFrame::Text("reply".to_owned())
    );
    assert_eq!(daemon_ch.send_nonce(), 1);
    assert_eq!(daemon_ch.receive_nonce(), 1);

    // Exact retry returns the cached ready and does NOT reset nonces.
    assert_eq!(
        daemon_ch.handle_rehandshake_hello(&hello_json).unwrap(),
        RetryOutcome::ResendReady(ready_json.clone())
    );
    assert_eq!(daemon_ch.send_nonce(), 1);
    assert_eq!(daemon_ch.receive_nonce(), 1);

    // Client ignores retransmitted hello.
    assert_eq!(
        client_ch.handle_rehandshake_hello(&hello_json).unwrap(),
        RetryOutcome::Ignore
    );

    // Different retransmitted hello fails with close code 1008 and closes channel.
    let (_, other_hello) = ClientHandshake::start(
        *daemon_static.public_key(),
        NoiseKeyPair::from_secret_bytes([0x99; 32]),
        NegotiatedParams {
            binary_ciphertext: true,
        },
    )
    .unwrap();
    let err = daemon_ch
        .handle_rehandshake_hello(&other_hello)
        .unwrap_err();
    assert_eq!(err.code(), CryptoErrorCode::RehandshakeTranscriptMismatch);
    assert_eq!(err.ws_close_code(), REHANDSHAKE_REJECTION_CODE);
    assert_eq!(err.message(), REHANDSHAKE_MISMATCH_CLOSE_REASON);
    assert!(!daemon_ch.is_open());
}

#[test]
fn rejects_legacy_envelopes_without_protected_field() {
    let (daemon_static, client_eph, daemon_eph) = make_keys();
    let legacy_hello = json!({
        "type": "e2ee_hello",
        "key": STANDARD.encode([0x44u8; 32]),
        "capabilities": { "binaryCiphertext": true }
    })
    .to_string();
    let err = DaemonHandshake::accept_hello(daemon_static.clone(), daemon_eph, &legacy_hello)
        .unwrap_err();
    assert_eq!(err.code(), CryptoErrorCode::ProtectedModeRequired);
    assert_eq!(err.ws_close_code(), 1008);

    let (client_hs, _) = ClientHandshake::start(
        *daemon_static.public_key(),
        client_eph,
        NegotiatedParams {
            binary_ciphertext: true,
        },
    )
    .unwrap();
    let legacy_ready = json!({
        "type": "e2ee_ready",
        "capabilities": { "binaryCiphertext": true }
    })
    .to_string();
    let err2 = client_hs.accept_ready(&legacy_ready).unwrap_err();
    assert_eq!(err2.code(), CryptoErrorCode::ProtectedModeRequired);
    assert_eq!(err2.ws_close_code(), 1008);
}
