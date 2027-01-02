use lyrel_protocol::capabilities::{
    ALL_SERVER_FEATURE_KEYS, ServerCapabilities, ServerFeatures, VoiceCapabilities,
};
use lyrel_protocol::compat_registry::COMPAT_REGISTRY;
use lyrel_protocol::envelope::{
    WsInboundEnvelope, WsRecordingStateMessage, decode_inbound_envelope,
};
use lyrel_protocol::session::voice_speech::{
    self, AssistantChunkPayload, AudioOutputPayload, DictationStreamAckPayload,
    DictationStreamErrorPayload, DictationStreamFinalPayload, DictationStreamFinishAcceptedPayload,
    DictationStreamPartialPayload, DictationStreamStartRequest, LocalSpeechModelInfo,
    LocalSpeechModelKind, LocalSpeechModelStatus, SetVoiceModeResponsePayload,
    SpeechLocalModelDeleteResponsePayload, SpeechLocalModelDownloadResponsePayload,
    SpeechLocalModelsListResponsePayload, TranscriptionResultPayload, VoiceInputStateKind,
    VoiceInputStatePayload, VoiceSpeechInbound, VoiceSpeechOutbound,
};
use lyrel_protocol::session::{
    SessionDomain, SessionInboundMessage, SessionOutboundMessage, decode_session_inbound_json,
    decode_session_outbound_json,
};
use lyrel_protocol::validation::WireDecodeError;
use serde_json::{Value, json};

#[test]
fn server_capabilities_voice_speech_settings_and_compat_registry_contract() {
    assert!(ALL_SERVER_FEATURE_KEYS.contains(&"speechSettings"));

    let compat_entry = COMPAT_REGISTRY
        .iter()
        .find(|entry| entry.marker == "speechSettings")
        .expect("missing COMPAT(speechSettings) entry in COMPAT_REGISTRY");
    assert_eq!(compat_entry.remove_after, "2027-04-18");

    let features: ServerFeatures = serde_json::from_value(json!({
        "speechSettings": true
    }))
    .unwrap();
    assert_eq!(features.speech_settings, Some(true));
    assert_eq!(
        serde_json::to_value(&features).unwrap()["speechSettings"],
        true
    );

    let caps: ServerCapabilities = serde_json::from_value(json!({
        "voice": {
            "dictation": true,
            "voice": false
        },
        "futureServerCap": { "enabled": true }
    }))
    .unwrap();
    assert_eq!(
        caps.voice,
        Some(VoiceCapabilities {
            dictation: true,
            voice: false,
        })
    );
    assert_eq!(caps.extra["futureServerCap"]["enabled"], true);

    let encoded = serde_json::to_value(&caps).unwrap();
    assert_eq!(encoded["voice"]["dictation"], true);
    assert_eq!(encoded["voice"]["voice"], false);
    assert_eq!(encoded["futureServerCap"]["enabled"], true);
    assert_eq!(
        serde_json::from_value::<ServerCapabilities>(encoded).unwrap(),
        caps
    );

    // Optional voice omitted when None.
    let empty = ServerCapabilities::default();
    assert_eq!(empty.voice, None);
    assert!(serde_json::to_value(&empty).unwrap().get("voice").is_none());

    // Malformed voice capability rejected.
    assert!(
        serde_json::from_value::<ServerCapabilities>(json!({
            "voice": { "dictation": "yes", "voice": false }
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ServerCapabilities>(json!({
            "voice": { "dictation": true }
        }))
        .is_err()
    );
}

#[test]
fn dictation_stream_start_transcription_prompt_is_backward_compatible() {
    // Legacy Paseo v0.22.4 payload omitting transcriptionPrompt still decodes.
    let legacy_raw = r#"{"type":"dictation_stream_start","dictationId":"dict-legacy","format":"audio/pcm;rate=16000;bits=16"}"#;
    let decoded = decode_session_inbound_json(legacy_raw).unwrap();
    assert_eq!(decoded.domain(), SessionDomain::VoiceSpeech);
    match &decoded {
        SessionInboundMessage::VoiceSpeech(inner) => match inner.as_ref() {
            VoiceSpeechInbound::DictationStreamStart(req) => {
                assert_eq!(req.dictation_id, "dict-legacy");
                assert_eq!(req.format, "audio/pcm;rate=16000;bits=16");
                assert_eq!(req.transcription_prompt, None);
            }
            other => panic!("unexpected variant: {other:?}"),
        },
        other => panic!("unexpected message: {other:?}"),
    }
    let reencoded: Value = serde_json::to_value(&decoded).unwrap();
    assert!(reencoded.get("transcriptionPrompt").is_none());

    // Extended payload carrying transcriptionPrompt round-trips losslessly.
    let req = DictationStreamStartRequest {
        dictation_id: "dict-ctx-1".to_owned(),
        format: "audio/pcm;rate=16000;bits=16".to_owned(),
        transcription_prompt: Some("Workspace: lyrel; symbols: AudioEngine, KeepAwake".to_owned()),
    };
    let wrapped = VoiceSpeechInbound::DictationStreamStart(req.clone());
    let json_str = serde_json::to_string(&wrapped).unwrap();
    let json_val: Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(
        json_val["transcriptionPrompt"],
        "Workspace: lyrel; symbols: AudioEngine, KeepAwake"
    );
    match decode_session_inbound_json(&json_str).unwrap() {
        SessionInboundMessage::VoiceSpeech(inner) => {
            assert_eq!(*inner, VoiceSpeechInbound::DictationStreamStart(req));
        }
        other => panic!("unexpected message: {other:?}"),
    }

    // Wrong type for transcriptionPrompt rejected.
    let bad_raw = r#"{"type":"dictation_stream_start","dictationId":"dict-bad","format":"audio/pcm;rate=16000;bits=16","transcriptionPrompt":123}"#;
    let err = decode_session_inbound_json(bad_raw).unwrap_err();
    assert!(matches!(err, WireDecodeError::Malformed { .. }));
}

#[test]
fn voice_speech_all_11_inbound_roundtrip_and_reject_malformed() {
    assert_eq!(voice_speech::INBOUND_TAGS.len(), 11);

    let samples = [
        r#"{"type":"voice_audio_chunk","audio":"AAAA","format":"audio/pcm;rate=16000;bits=16","isLast":false}"#,
        r#"{"type":"audio_played","id":"aud-1"}"#,
        r#"{"type":"abort_request"}"#,
        r#"{"type":"set_voice_mode","enabled":true,"agentId":"agt-1","requestId":"req-vm-1"}"#,
        r#"{"type":"dictation_stream_start","dictationId":"dict-1","format":"audio/pcm;rate=16000;bits=16","transcriptionPrompt":"Lyrel"}"#,
        r#"{"type":"dictation_stream_chunk","dictationId":"dict-1","seq":0,"audio":"AQID","format":"audio/pcm;rate=16000;bits=16"}"#,
        r#"{"type":"dictation_stream_finish","dictationId":"dict-1","finalSeq":4}"#,
        r#"{"type":"dictation_stream_cancel","dictationId":"dict-1"}"#,
        r#"{"type":"speech.local_models.list.request","requestId":"req-m-1"}"#,
        r#"{"type":"speech.local_models.download.request","requestId":"req-m-2","modelId":"parakeet-tdt"}"#,
        r#"{"type":"speech.local_models.delete.request","requestId":"req-m-3","modelId":"parakeet-tdt"}"#,
    ];

    for (raw, expected_tag) in samples.iter().zip(voice_speech::INBOUND_TAGS.iter()) {
        let msg = decode_session_inbound_json(raw).unwrap();
        assert_eq!(msg.domain(), SessionDomain::VoiceSpeech);
        assert_eq!(msg.wire_type(), *expected_tag);

        let reencoded = serde_json::to_string(&msg).unwrap();
        let redecoded = decode_session_inbound_json(&reencoded).unwrap();
        assert_eq!(redecoded, msg, "roundtrip mismatch for {expected_tag}");
    }

    // Forward-compatible unknown fields are ignored.
    let with_extra =
        r#"{"type":"dictation_stream_finish","dictationId":"dict-1","finalSeq":2,"futureField":9}"#;
    assert_eq!(
        decode_session_inbound_json(with_extra).unwrap().wire_type(),
        "dictation_stream_finish"
    );

    // Malformed inbound payloads rejected.
    for bad in [
        r#"{"type":"voice_audio_chunk","audio":"AAAA","format":"pcm"}"#,
        r#"{"type":"audio_played","id":42}"#,
        r#"{"type":"set_voice_mode","enabled":"true"}"#,
        r#"{"type":"dictation_stream_start","dictationId":"dict-1"}"#,
        r#"{"type":"dictation_stream_chunk","dictationId":"dict-1","seq":-1,"audio":"AQ==","format":"pcm"}"#,
        r#"{"type":"dictation_stream_finish","dictationId":"dict-1","finalSeq":"end"}"#,
        r#"{"type":"dictation_stream_cancel"}"#,
        r#"{"type":"speech.local_models.list.request"}"#,
        r#"{"type":"speech.local_models.download.request","requestId":"r1"}"#,
        r#"{"type":"speech.local_models.delete.request","modelId":"m1"}"#,
    ] {
        let err = decode_session_inbound_json(bad).unwrap_err();
        assert!(
            matches!(err, WireDecodeError::Malformed { .. }),
            "expected Malformed for {bad}, got {err:?}"
        );
    }
}

#[test]
fn voice_speech_all_13_outbound_typed_payloads_roundtrip_and_reject_malformed() {
    assert_eq!(voice_speech::OUTBOUND_TAGS.len(), 13);
    assert!(std::mem::size_of::<SessionInboundMessage>() <= 64);
    assert!(std::mem::size_of::<SessionOutboundMessage>() <= 64);

    let model = LocalSpeechModelInfo {
        id: "parakeet-tdt-0.6b".to_owned(),
        name: "Parakeet TDT".to_owned(),
        kind: LocalSpeechModelKind::Stt,
        status: LocalSpeechModelStatus::Ready,
        size_bytes: Some(640_000_000),
        progress: Some(100),
        error: None,
    };

    let cases: Vec<VoiceSpeechOutbound> = vec![
        VoiceSpeechOutbound::AssistantChunk {
            payload: AssistantChunkPayload {
                text: "Hello from voice".to_owned(),
                is_final: true,
                agent_id: Some("agt-1".to_owned()),
            },
        },
        VoiceSpeechOutbound::AudioOutput {
            payload: AudioOutputPayload {
                id: "aud-out-1".to_owned(),
                audio: "AAAAAQ==".to_owned(),
                format: "audio/pcm;rate=16000;bits=16".to_owned(),
                is_last: true,
            },
        },
        VoiceSpeechOutbound::TranscriptionResult {
            payload: TranscriptionResultPayload {
                text: "Run cargo test".to_owned(),
                agent_id: Some("agt-1".to_owned()),
                is_final: true,
            },
        },
        VoiceSpeechOutbound::VoiceInputState {
            payload: VoiceInputStatePayload {
                state: VoiceInputStateKind::Interrupted,
                agent_id: Some("agt-1".to_owned()),
                reason: Some("barge_in".to_owned()),
            },
        },
        VoiceSpeechOutbound::DictationStreamAck {
            payload: DictationStreamAckPayload {
                dictation_id: "dict-1".to_owned(),
                ack_seq: 3,
            },
        },
        VoiceSpeechOutbound::DictationStreamFinishAccepted {
            payload: DictationStreamFinishAcceptedPayload {
                dictation_id: "dict-1".to_owned(),
                timeout_ms: Some(25_500),
            },
        },
        VoiceSpeechOutbound::DictationStreamPartial {
            payload: DictationStreamPartialPayload {
                dictation_id: "dict-1".to_owned(),
                text: "Hello wor".to_owned(),
            },
        },
        VoiceSpeechOutbound::DictationStreamFinal {
            payload: DictationStreamFinalPayload {
                dictation_id: "dict-1".to_owned(),
                text: "Hello world".to_owned(),
            },
        },
        VoiceSpeechOutbound::DictationStreamError {
            payload: DictationStreamErrorPayload {
                dictation_id: "dict-1".to_owned(),
                code: "worker_crashed".to_owned(),
                message: "speech worker exited unexpectedly".to_owned(),
                committed_text: Some("Hello".to_owned()),
                retryable: true,
            },
        },
        VoiceSpeechOutbound::SetVoiceModeResponse {
            payload: SetVoiceModeResponsePayload {
                enabled: false,
                request_id: Some("req-vm-1".to_owned()),
                agent_id: Some("agt-1".to_owned()),
                error_code: Some("voice_mode_disabled".to_owned()),
                error: Some("Enable voice mode in Settings first".to_owned()),
            },
        },
        VoiceSpeechOutbound::SpeechLocalModelsListResponse {
            payload: SpeechLocalModelsListResponsePayload {
                request_id: "req-m-1".to_owned(),
                models: vec![model.clone()],
                error: None,
            },
        },
        VoiceSpeechOutbound::SpeechLocalModelsDownloadResponse {
            payload: SpeechLocalModelDownloadResponsePayload {
                request_id: "req-m-2".to_owned(),
                model_id: model.id.clone(),
                ok: true,
                model: Some(model.clone()),
                error: None,
            },
        },
        VoiceSpeechOutbound::SpeechLocalModelsDeleteResponse {
            payload: SpeechLocalModelDeleteResponsePayload {
                request_id: "req-m-3".to_owned(),
                model_id: model.id.clone(),
                ok: true,
                error: None,
            },
        },
    ];

    assert_eq!(cases.len(), voice_speech::OUTBOUND_TAGS.len());

    for (msg, expected_tag) in cases.iter().zip(voice_speech::OUTBOUND_TAGS.iter()) {
        assert_eq!(msg.wire_type(), *expected_tag);

        let raw_val = serde_json::to_value(msg).unwrap();
        assert_eq!(raw_val["type"], *expected_tag);
        assert!(
            raw_val.get("payload").is_some_and(Value::is_object),
            "outbound {expected_tag} must wrap body in payload object: {raw_val}"
        );

        let raw = serde_json::to_string(&raw_val).unwrap();
        let decoded = decode_session_outbound_json(&raw).unwrap();
        assert_eq!(decoded.domain(), SessionDomain::VoiceSpeech);
        assert_eq!(decoded.wire_type(), *expected_tag);
        match decoded {
            SessionOutboundMessage::VoiceSpeech(inner) => assert_eq!(*inner, *msg),
            other => panic!("unexpected outbound variant: {other:?}"),
        }
    }

    // `ack_seq: -1` (before any chunk is acknowledged) is valid.
    let initial_ack = decode_session_outbound_json(
        r#"{"type":"dictation_stream_ack","payload":{"dictationId":"d1","ackSeq":-1}}"#,
    )
    .unwrap();
    match initial_ack {
        SessionOutboundMessage::VoiceSpeech(inner) => match *inner {
            VoiceSpeechOutbound::DictationStreamAck { payload } => {
                assert_eq!(payload.ack_seq, -1);
            }
            other => panic!("unexpected variant: {other:?}"),
        },
        other => panic!("unexpected message: {other:?}"),
    }

    // Optional fields default cleanly (e.g. legacy finish_accepted without timeoutMs).
    let minimal_finish = decode_session_outbound_json(
        r#"{"type":"dictation_stream_finish_accepted","payload":{"dictationId":"d1"}}"#,
    )
    .unwrap();
    match minimal_finish {
        SessionOutboundMessage::VoiceSpeech(inner) => match *inner {
            VoiceSpeechOutbound::DictationStreamFinishAccepted { payload } => {
                assert_eq!(payload.timeout_ms, None);
            }
            other => panic!("unexpected variant: {other:?}"),
        },
        other => panic!("unexpected message: {other:?}"),
    }

    // Explicit `error: null` from Paseo v0.22.4 fixture decodes cleanly.
    let list_with_null_error = decode_session_outbound_json(
        r#"{"type":"speech.local_models.list.response","payload":{"requestId":"req-sp-1","models":[],"error":null}}"#,
    )
    .unwrap();
    match list_with_null_error {
        SessionOutboundMessage::VoiceSpeech(inner) => match *inner {
            VoiceSpeechOutbound::SpeechLocalModelsListResponse { payload } => {
                assert_eq!(payload.request_id, "req-sp-1");
                assert!(payload.models.is_empty());
                assert_eq!(payload.error, None);
            }
            other => panic!("unexpected variant: {other:?}"),
        },
        other => panic!("unexpected message: {other:?}"),
    }

    // Closed enum round-trips.
    for (raw, expected) in [
        ("\"idle\"", VoiceInputStateKind::Idle),
        ("\"listening\"", VoiceInputStateKind::Listening),
        ("\"thinking\"", VoiceInputStateKind::Thinking),
        ("\"speaking\"", VoiceInputStateKind::Speaking),
        ("\"interrupted\"", VoiceInputStateKind::Interrupted),
    ] {
        let parsed: VoiceInputStateKind = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
    }

    for (raw, expected) in [
        ("\"stt\"", LocalSpeechModelKind::Stt),
        ("\"tts\"", LocalSpeechModelKind::Tts),
        ("\"vad\"", LocalSpeechModelKind::Vad),
    ] {
        let parsed: LocalSpeechModelKind = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
    }

    for (raw, expected) in [
        ("\"not_downloaded\"", LocalSpeechModelStatus::NotDownloaded),
        ("\"downloading\"", LocalSpeechModelStatus::Downloading),
        ("\"ready\"", LocalSpeechModelStatus::Ready),
        ("\"error\"", LocalSpeechModelStatus::Error),
    ] {
        let parsed: LocalSpeechModelStatus = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
    }

    // Forward-compatible extra fields inside payload are ignored.
    let forward = decode_session_outbound_json(
        r#"{"type":"dictation_stream_partial","payload":{"dictationId":"d1","text":"hi","futureField":true}}"#,
    )
    .unwrap();
    assert_eq!(forward.wire_type(), "dictation_stream_partial");

    // Malformed payloads and unknown closed enum variants rejected.
    for bad in [
        r#"{"type":"assistant_chunk","text":"missing payload wrapper"}"#,
        r#"{"type":"assistant_chunk","payload":{"isFinal":true}}"#,
        r#"{"type":"audio_output","payload":{"id":"a1","audio":"AA=="}}"#,
        r#"{"type":"transcription_result","payload":{"text":123}}"#,
        r#"{"type":"voice_input_state","payload":{"state":"unknown_state"}}"#,
        r#"{"type":"dictation_stream_ack","payload":{"dictationId":"d1","ackSeq":"zero"}}"#,
        r#"{"type":"dictation_stream_finish_accepted","payload":{"dictationId":"d1","timeoutMs":-5}}"#,
        r#"{"type":"dictation_stream_partial","payload":{"dictationId":"d1"}}"#,
        r#"{"type":"dictation_stream_final","payload":{"text":"no id"}}"#,
        r#"{"type":"dictation_stream_error","payload":{"dictationId":"d1","code":"err"}}"#,
        r#"{"type":"set_voice_mode_response","payload":{"enabled":"yes"}}"#,
        r#"{"type":"speech.local_models.list.response","payload":{"requestId":"r1","models":[{"id":"m1","name":"M1","kind":"llm","status":"ready"}]}}"#,
        r#"{"type":"speech.local_models.list.response","payload":{"requestId":"r1","models":[{"id":"m1","name":"M1","kind":"stt","status":"corrupt"}]}}"#,
        r#"{"type":"speech.local_models.download.response","payload":{"requestId":"r1","modelId":"m1"}}"#,
        r#"{"type":"speech.local_models.delete.response","payload":{"requestId":"r1","ok":true}}"#,
    ] {
        let err = decode_session_outbound_json(bad).unwrap_err();
        assert!(
            matches!(err, WireDecodeError::Malformed { .. }),
            "expected Malformed for {bad}, got {err:?}"
        );
    }
}

#[test]
fn top_level_recording_state_envelope_roundtrips_and_rejects_malformed() {
    for is_recording in [true, false] {
        let env = WsInboundEnvelope::RecordingState(WsRecordingStateMessage { is_recording });
        let raw = serde_json::to_string(&env).unwrap();
        let val: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["type"], "recording_state");
        assert_eq!(val["isRecording"], is_recording);

        match decode_inbound_envelope(&raw).unwrap() {
            WsInboundEnvelope::RecordingState(msg) => {
                assert_eq!(msg.is_recording, is_recording);
            }
            other => panic!("expected RecordingState, got {other:?}"),
        }
    }

    for bad in [
        r#"{"type":"recording_state"}"#,
        r#"{"type":"recording_state","isRecording":"yes"}"#,
    ] {
        let err = decode_inbound_envelope(bad).unwrap_err();
        assert!(matches!(err, WireDecodeError::Malformed { .. }));
    }
}
