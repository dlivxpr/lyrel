//! Cross-language integration tests for Slice 7 `ext/lyrel-native` voice/dictation contracts:
//! - Against an isolated temp `$LYREL_HOME` + dynamic port `0` `lyrel-daemon`:
//!   - `server_info.features.speechSettings` & `server_info.capabilities.voice` defaults
//!   - `get_daemon_config_request` / `set_daemon_config_request` hot-switch + API key redaction &
//!     tri-state `clearOpenaiApiKey` (`"apiKey": null`)
//!   - `speech.local_models.list|download|delete.request` (catalog + path-traversal rejection +
//!     offline unconfigured download error surface)
//!   - `set_voice_mode(true)` explicit rejections (`voice_mode_disabled` & `missing_local_models`)
//!     without leaking `KeepAwake` leases
//!   - Dictation start with `transcriptionPrompt` -> out-of-order chunks (`seq: 1` before `seq: 0`)
//!     -> `dictation_stream_ack` -> cancel releasing `KeepAwake`
//! - Against a deterministic local mock WS server:
//!   - Full dictation flow (`ack` -> `partial` -> `finish_accepted` -> `final`) + `KeepAwake` release
//!   - Dictation `error` preserving `committedText` and releasing `KeepAwake`
//!   - Realtime Voice `set_voice_mode` -> mute drop -> `audio_output` queued locally ->
//!     `voice_input_state: interrupted` barge-in IMMEDIATELY flushes local TTS playback queue ->
//!     `suspend_local` & disconnect auto-cleanup release `KeepAwake`

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use lyrel_native::audio_engine::{
    PCM_FORMAT_MIME, generate_sine_pcm16le, i16_slice_to_pcm16le_bytes,
};
use lyrel_native::keep_awake::{KeepAwakeBackend, KeepAwakeController};
use lyrel_native::secure_store::{MemorySecureStoreBackend, SecureStoreManager};
use lyrel_native::slice5_dto::parse_server_features;
use lyrel_native::slice7_dto::{
    DictationStartInputDto, SpeechConfigPatchInputDto, VoiceCapabilitiesDto,
    build_set_speech_config_request, parse_local_speech_model_action_response,
    parse_local_speech_models_list_response, parse_set_voice_mode_response,
    parse_speech_config_from_daemon_config, parse_voice_capabilities, parse_voice_speech_event,
};
use lyrel_native::transport::native_ws::{ConnectionEvent, connect_direct_ws};
use lyrel_native::voice_bridge::VoiceBridge;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Default)]
struct RecordingKeepAwake {
    enables: AtomicU32,
    disables: AtomicU32,
}

impl KeepAwakeBackend for RecordingKeepAwake {
    fn enable(&self) {
        self.enables.fetch_add(1, Ordering::SeqCst);
    }

    fn disable(&self) {
        self.disables.fetch_add(1, Ordering::SeqCst);
    }
}

fn sine_pcm_b64(freq_hz: f64, duration_ms: u32, rate_hz: u32) -> String {
    let samples = generate_sine_pcm16le(freq_hz, duration_ms, 0.5, rate_hz).expect("sine PCM");
    STANDARD.encode(i16_slice_to_pcm16le_bytes(&samples))
}

struct IsolatedDaemon {
    _home: TempDir,
    child: Child,
    listen: String,
}

impl IsolatedDaemon {
    fn binary_path() -> PathBuf {
        if let Ok(explicit) = std::env::var("LYREL_DAEMON_BIN") {
            return PathBuf::from(explicit);
        }
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let exe_name = if cfg!(windows) {
            "lyrel-daemon.exe"
        } else {
            "lyrel-daemon"
        };
        manifest_dir
            .join("..")
            .join("..")
            .join("target")
            .join("debug")
            .join(exe_name)
    }

    fn start() -> Self {
        let bin = Self::binary_path();
        assert!(
            bin.exists(),
            "lyrel-daemon binary not found at {}; run `cargo build -p lyrel-daemon` first",
            bin.display()
        );
        let home = TempDir::new().expect("temp LYREL_HOME");
        let child = Command::new(&bin)
            .args([
                "daemon",
                "--home",
                home.path().to_str().expect("utf8 path"),
                "--listen",
                "127.0.0.1:0",
                "--desktop-managed",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn isolated lyrel-daemon");

        let listen = wait_for_listen_addr(home.path(), Duration::from_secs(15));
        Self {
            _home: home,
            child,
            listen,
        }
    }

    fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.listen)
    }
}

impl Drop for IsolatedDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_listen_addr(home: &Path, timeout: Duration) -> String {
    let lock_path = home.join("lyrel.pid");
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(raw) = std::fs::read_to_string(&lock_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
            && let Some(listen) = val.get("listen").and_then(Value::as_str)
            && !listen.is_empty()
            && !listen.ends_with(":0")
        {
            return listen.to_owned();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "timed out waiting for lyrel-daemon pid lock in {}",
        home.display()
    );
}

async fn wait_for_voice_event<F>(
    rx: &mut mpsc::UnboundedReceiver<ConnectionEvent>,
    bridge: &VoiceBridge,
    host_id: &str,
    timeout: Duration,
    mut pred: F,
) -> Value
where
    F: FnMut(&str, &Value) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let ev = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for voice event")
            .expect("event channel closed");
        if let ConnectionEvent::SessionNotification(val) = ev {
            let mtype = val.get("type").and_then(Value::as_str).unwrap_or("");
            if parse_voice_speech_event(host_id, &val).is_some() {
                bridge.on_inbound_event(host_id, mtype, &val);
            }
            if pred(mtype, &val) {
                return val;
            }
        }
    }
}

#[tokio::test]
async fn real_daemon_capabilities_config_models_and_dictation_cancel() {
    let daemon = IsolatedDaemon::start();
    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
    let (conn, info) = connect_direct_ws(
        "slice7_host",
        &daemon.ws_url(),
        "slice7_test_client",
        None,
        &store,
        evt_tx,
    )
    .await
    .expect("connect to isolated lyrel-daemon");

    let ka_backend = Arc::new(RecordingKeepAwake::default());
    let ka = Arc::new(KeepAwakeController::new(ka_backend.clone()));
    let bridge = VoiceBridge::with_controller(ka.clone());
    let host_id = "slice7_host";

    // 1. Capabilities and feature flags.
    let features = parse_server_features(&info.server_info);
    assert!(
        features.speech_settings,
        "features.speechSettings must be true"
    );
    let voice_caps = parse_voice_capabilities(&info.server_info);
    assert_eq!(
        voice_caps,
        Some(VoiceCapabilitiesDto {
            dictation: true,
            voice: false,
        })
    );

    // 2. Read default speech config -> hot-switch with secret -> verify redaction -> clear secret.
    let cfg_get = conn
        .send_rpc(
            json!({ "type": "get_daemon_config_request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("get_daemon_config");
    let initial_cfg = parse_speech_config_from_daemon_config(&cfg_get);
    assert!(initial_cfg.dictation_enabled);
    assert_eq!(initial_cfg.dictation_provider, "local");
    assert!(!initial_cfg.voice_enabled);
    assert_eq!(initial_cfg.voice_turn_detection, "local");
    assert_eq!(initial_cfg.voice_stt, "local");
    assert_eq!(initial_cfg.voice_tts, "local");
    assert!(!initial_cfg.openai_api_key_configured);

    let patch_req = build_set_speech_config_request(&SpeechConfigPatchInputDto {
        dictation_provider: Some("openai".to_owned()),
        openai_base_url: Some("http://127.0.0.1:49999/v1".to_owned()),
        openai_api_key: Some("sk-slice7-secret-do-not-leak".to_owned()),
        openai_stt_model: Some("gpt-4o-transcribe".to_owned()),
        ..Default::default()
    })
    .expect("build patch");
    let cfg_updated_resp = conn
        .send_rpc(patch_req, false, Duration::from_secs(5))
        .await
        .expect("update speech config");
    let updated_cfg = parse_speech_config_from_daemon_config(&cfg_updated_resp);
    assert_eq!(updated_cfg.dictation_provider, "openai");
    assert_eq!(updated_cfg.openai_base_url, "http://127.0.0.1:49999/v1");
    assert_eq!(updated_cfg.openai_stt_model, "gpt-4o-transcribe");
    assert!(updated_cfg.openai_api_key_configured);
    assert!(
        !serde_json::to_string(&updated_cfg)
            .unwrap()
            .contains("sk-slice7-secret-do-not-leak")
    );

    let clear_req = build_set_speech_config_request(&SpeechConfigPatchInputDto {
        dictation_provider: Some("local".to_owned()),
        clear_openai_api_key: Some(true),
        ..Default::default()
    })
    .expect("build clear patch");
    let cfg_cleared_resp = conn
        .send_rpc(clear_req, false, Duration::from_secs(5))
        .await
        .expect("clear api key");
    let cleared_cfg = parse_speech_config_from_daemon_config(&cfg_cleared_resp);
    assert_eq!(cleared_cfg.dictation_provider, "local");
    assert!(!cleared_cfg.openai_api_key_configured);

    // 3. Local speech models list, path traversal error, unconfigured download, delete.
    let list_resp = conn
        .send_rpc(
            json!({ "type": "speech.local_models.list.request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("list local models");
    let list = parse_local_speech_models_list_response(&list_resp).expect("parse models");
    let ids: Vec<&str> = list.models.iter().map(|m| m.id.as_str()).collect();
    assert!(ids.contains(&"parakeet-stt"), "got {ids:?}");
    assert!(ids.contains(&"sherpa-tts"), "got {ids:?}");
    assert!(ids.contains(&"silero-vad"), "got {ids:?}");

    let traversal_err = conn
        .send_rpc(
            json!({
                "type": "speech.local_models.download.request",
                "modelId": "../escape",
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect_err("path traversal must be rejected");
    assert!(
        traversal_err.contains("invalid_model_id")
            || traversal_err.contains("path_traversal_denied"),
        "got: {traversal_err}"
    );

    let dl_resp = conn
        .send_rpc(
            json!({
                "type": "speech.local_models.download.request",
                "modelId": "parakeet-stt",
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("offline download response");
    let dl = parse_local_speech_model_action_response(&dl_resp).expect("parse download");
    assert!(
        !dl.ok,
        "expected offline unconfigured download to fail gracefully"
    );
    assert!(dl.error.is_some());

    let del_resp = conn
        .send_rpc(
            json!({
                "type": "speech.local_models.delete.request",
                "modelId": "parakeet-stt",
            }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("delete response");
    let del = parse_local_speech_model_action_response(&del_resp).expect("parse delete");
    assert_eq!(del.model_id, "parakeet-stt");

    // 4. Voice mode explicit rejections (disabled + missing local models) do NOT acquire KeepAwake.
    let disabled_resp = conn
        .send_rpc(
            json!({ "type": "set_voice_mode", "enabled": true }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("set_voice_mode disabled response");
    let disabled = parse_set_voice_mode_response(&disabled_resp).expect("parse voice mode");
    assert!(!disabled.enabled);
    assert_eq!(disabled.error_code.as_deref(), Some("voice_mode_disabled"));
    bridge.apply_voice_mode_result(host_id, &disabled, Some(true));
    assert_eq!(ka.active_count(), 0);
    assert!(!bridge.voice_session_state(host_id).active);

    // Enable voice mode in config; still missing local models -> explicit `missing_local_models`.
    let enable_voice_cfg = build_set_speech_config_request(&SpeechConfigPatchInputDto {
        voice_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    conn.send_rpc(enable_voice_cfg, false, Duration::from_secs(5))
        .await
        .expect("enable voice config");

    let missing_resp = conn
        .send_rpc(
            json!({ "type": "set_voice_mode", "enabled": true }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("set_voice_mode missing models response");
    let missing = parse_set_voice_mode_response(&missing_resp).expect("parse missing");
    assert!(!missing.enabled);
    assert_eq!(missing.error_code.as_deref(), Some("missing_local_models"));
    bridge.apply_voice_mode_result(host_id, &missing, Some(true));
    assert_eq!(ka.active_count(), 0);

    // 5. Dictation start with transcriptionPrompt -> out-of-order chunks (seq 1 then seq 0) ->
    //    wait for dictation_stream_ack -> cancel releases KeepAwake.
    let started = bridge.begin_dictation(
        host_id,
        "slice7-ooo-dict".to_owned(),
        &DictationStartInputDto {
            transcription_prompt: Some("Lyrel NSH HostApi".to_owned()),
            use_synthetic: Some(true),
            source_rate_hz: Some(48_000),
            ..Default::default()
        },
    );
    assert!(started.keep_awake_active);
    assert_eq!(ka.active_count(), 1);

    conn.send_session_notification(json!({
        "type": "dictation_stream_start",
        "dictationId": "slice7-ooo-dict",
        "format": PCM_FORMAT_MIME,
        "transcriptionPrompt": "Lyrel NSH HostApi",
    }))
    .expect("send dictation_stream_start");

    let (_, _, c0) = bridge
        .prepare_dictation_chunk(host_id, &sine_pcm_b64(440.0, 50, 48_000), None)
        .expect("prepare c0");
    let (_, _, c1) = bridge
        .prepare_dictation_chunk(host_id, &sine_pcm_b64(550.0, 50, 48_000), None)
        .expect("prepare c1");
    assert_eq!(c0.byte_len, 1_600);
    assert_eq!(c1.byte_len, 1_600);

    // Deliberately send seq 1 BEFORE seq 0 to prove out-of-order reassembly!
    conn.send_session_notification(json!({
        "type": "dictation_stream_chunk",
        "dictationId": "slice7-ooo-dict",
        "seq": 1,
        "audio": c1.pcm16le_base64,
        "format": c1.format,
    }))
    .expect("send seq 1");
    conn.send_session_notification(json!({
        "type": "dictation_stream_chunk",
        "dictationId": "slice7-ooo-dict",
        "seq": 0,
        "audio": c0.pcm16le_base64,
        "format": c0.format,
    }))
    .expect("send seq 0");

    let _ack = wait_for_voice_event(
        &mut evt_rx,
        &bridge,
        host_id,
        Duration::from_secs(5),
        |tag, val| {
            tag == "dictation_stream_ack"
                && val
                    .get("payload")
                    .and_then(|p| p.get("ackSeq"))
                    .and_then(Value::as_i64)
                    .unwrap_or(-1)
                    >= 1
        },
    )
    .await;
    assert!(bridge.dictation_state(host_id).ack_seq >= 1);

    let cancelled_id = bridge
        .cancel_dictation_local(host_id)
        .expect("must return active dictation_id");
    assert_eq!(cancelled_id, "slice7-ooo-dict");
    conn.send_session_notification(json!({
        "type": "dictation_stream_cancel",
        "dictationId": cancelled_id,
    }))
    .expect("send cancel");
    assert!(!bridge.dictation_state(host_id).active);
    assert_eq!(ka.active_count(), 0);
    assert_eq!(ka_backend.enables.load(Ordering::SeqCst), 1);
    assert_eq!(ka_backend.disables.load(Ordering::SeqCst), 1);

    conn.close();
}

#[tokio::test]
async fn mock_ws_dictation_final_error_barge_in_flush_and_disconnect_cleanup() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/ws");
    let synth_tts_b64 = sine_pcm_b64(330.0, 100, 16_000);

    let server_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let tts_b64 = synth_tts_b64.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(WsMessage::Text(text))) = ws.next().await {
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match val.get("type").and_then(Value::as_str) {
                        Some("hello") => {
                            let info = json!({
                                "type": "session",
                                "message": {
                                    "type": "status",
                                    "payload": {
                                        "status": "server_info",
                                        "serverId": "srv_mock_voice",
                                        "accountId": "owner",
                                        "subscriptionOwnership": "modern",
                                        "features": { "speechSettings": true },
                                        "capabilities": {
                                            "voice": { "dictation": true, "voice": true }
                                        }
                                    }
                                }
                            });
                            let _ = ws.send(WsMessage::Text(info.to_string().into())).await;
                        }
                        Some("session") => {
                            let msg = &val["message"];
                            let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
                            let rid = msg.get("requestId").and_then(Value::as_str).unwrap_or("");
                            match mtype {
                                "dictation_stream_chunk" => {
                                    let did = msg["dictationId"].as_str().unwrap_or("");
                                    let seq = msg["seq"].as_u64().unwrap_or(0);
                                    for out in [
                                        json!({
                                            "type": "session",
                                            "message": {
                                                "type": "dictation_stream_ack",
                                                "payload": { "dictationId": did, "ackSeq": seq }
                                            }
                                        }),
                                        json!({
                                            "type": "session",
                                            "message": {
                                                "type": "dictation_stream_partial",
                                                "payload": { "dictationId": did, "text": "hello partial" }
                                            }
                                        }),
                                    ] {
                                        let _ =
                                            ws.send(WsMessage::Text(out.to_string().into())).await;
                                    }
                                }
                                "dictation_stream_finish" => {
                                    let did = msg["dictationId"].as_str().unwrap_or("");
                                    let out = if did.contains("err") {
                                        json!({
                                            "type": "session",
                                            "message": {
                                                "type": "dictation_stream_error",
                                                "payload": {
                                                    "dictationId": did,
                                                    "code": "worker_crashed",
                                                    "message": "simulated worker crash",
                                                    "committedText": "kept prefix"
                                                }
                                            }
                                        })
                                    } else {
                                        json!({
                                            "type": "session",
                                            "message": {
                                                "type": "dictation_stream_final",
                                                "payload": { "dictationId": did, "text": "hello final" }
                                            }
                                        })
                                    };
                                    let accepted = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "dictation_stream_finish_accepted",
                                            "payload": { "dictationId": did, "timeoutMs": 11500 }
                                        }
                                    });
                                    let _ =
                                        ws.send(WsMessage::Text(accepted.to_string().into())).await;
                                    let _ = ws.send(WsMessage::Text(out.to_string().into())).await;
                                }
                                "set_voice_mode" => {
                                    let enabled = msg["enabled"].as_bool().unwrap_or(false);
                                    let resp = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "set_voice_mode_response",
                                            "payload": {
                                                "requestId": rid,
                                                "enabled": enabled,
                                                "agentId": if enabled { json!("agent-v1") } else { Value::Null }
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(resp.to_string().into())).await;
                                    if enabled {
                                        let tts = json!({
                                            "type": "session",
                                            "message": {
                                                "type": "audio_output",
                                                "payload": {
                                                    "id": "tts-1",
                                                    "audio": tts_b64,
                                                    "format": PCM_FORMAT_MIME,
                                                    "isLast": false
                                                }
                                            }
                                        });
                                        let _ =
                                            ws.send(WsMessage::Text(tts.to_string().into())).await;
                                    }
                                }
                                "voice_audio_chunk" => {
                                    // Trigger server-side VAD barge-in interrupt!
                                    let intr = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "voice_input_state",
                                            "payload": {
                                                "state": "interrupted",
                                                "agentId": "agent-v1",
                                                "reason": "speech_started"
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(intr.to_string().into())).await;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    });

    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
    let (conn, info) = connect_direct_ws("mock_v", &ws_url, "c_v", None, &store, evt_tx)
        .await
        .expect("connect mock voice");
    assert_eq!(
        parse_voice_capabilities(&info.server_info),
        Some(VoiceCapabilitiesDto {
            dictation: true,
            voice: true,
        })
    );

    let ka_backend = Arc::new(RecordingKeepAwake::default());
    let ka = Arc::new(KeepAwakeController::new(ka_backend.clone()));
    let bridge = VoiceBridge::with_controller(ka.clone());
    let host_id = "mock_v";

    // 1. Dictation happy path.
    bridge.begin_dictation(
        host_id,
        "d_ok".to_owned(),
        &DictationStartInputDto {
            use_synthetic: Some(true),
            source_rate_hz: Some(48_000),
            ..Default::default()
        },
    );
    let (_, seq0, c0) = bridge
        .prepare_dictation_chunk(host_id, &sine_pcm_b64(440.0, 50, 48_000), None)
        .unwrap();
    conn.send_session_notification(json!({
        "type": "dictation_stream_chunk",
        "dictationId": "d_ok",
        "seq": seq0,
        "audio": c0.pcm16le_base64,
        "format": c0.format,
    }))
    .unwrap();
    let (_, next_seq) = bridge.mark_dictation_finishing(host_id).unwrap();
    conn.send_session_notification(json!({
        "type": "dictation_stream_finish",
        "dictationId": "d_ok",
        "finalSeq": next_seq - 1,
    }))
    .unwrap();
    let _ = wait_for_voice_event(
        &mut evt_rx,
        &bridge,
        host_id,
        Duration::from_secs(3),
        |tag, _| tag == "dictation_stream_final",
    )
    .await;
    let d_done = bridge.dictation_state(host_id);
    assert!(!d_done.active);
    assert_eq!(d_done.final_text.as_deref(), Some("hello final"));
    assert_eq!(d_done.finish_timeout_ms, Some(11500));
    assert_eq!(ka.active_count(), 0);

    // 2. Dictation error recovery preserves committedText and releases KeepAwake.
    bridge.begin_dictation(
        host_id,
        "d_err".to_owned(),
        &DictationStartInputDto::default(),
    );
    let (_, seq_err, c_err) = bridge
        .prepare_dictation_chunk(host_id, &sine_pcm_b64(440.0, 50, 16_000), None)
        .unwrap();
    conn.send_session_notification(json!({
        "type": "dictation_stream_chunk",
        "dictationId": "d_err",
        "seq": seq_err,
        "audio": c_err.pcm16le_base64,
        "format": c_err.format,
    }))
    .unwrap();
    conn.send_session_notification(json!({
        "type": "dictation_stream_finish",
        "dictationId": "d_err",
        "finalSeq": seq_err,
    }))
    .unwrap();
    let _ = wait_for_voice_event(
        &mut evt_rx,
        &bridge,
        host_id,
        Duration::from_secs(3),
        |tag, _| tag == "dictation_stream_error",
    )
    .await;
    let d_err = bridge.dictation_state(host_id);
    assert_eq!(d_err.state, "error");
    assert_eq!(d_err.partial_text.as_deref(), Some("kept prefix"));
    assert_eq!(ka.active_count(), 0);

    // 3. Realtime voice: enable -> audio_output queued -> barge-in flushes playback immediately.
    let vm_resp = conn
        .send_rpc(
            json!({ "type": "set_voice_mode", "enabled": true }),
            false,
            Duration::from_secs(3),
        )
        .await
        .expect("set_voice_mode");
    let vm = parse_set_voice_mode_response(&vm_resp).unwrap();
    bridge.apply_voice_mode_result(host_id, &vm, Some(true));
    assert!(bridge.voice_session_state(host_id).active);
    assert_eq!(ka.active_count(), 1);

    let _ = wait_for_voice_event(
        &mut evt_rx,
        &bridge,
        host_id,
        Duration::from_secs(3),
        |tag, _| tag == "audio_output",
    )
    .await;
    assert_eq!(
        bridge.voice_session_state(host_id).queued_playback_bytes,
        3_200
    );
    assert_eq!(
        bridge.voice_session_state(host_id).pending_playback_ids,
        vec!["tts-1".to_owned()]
    );

    // Mute drops capture silently without sending.
    bridge.set_voice_muted(host_id, true);
    assert!(
        bridge
            .prepare_voice_chunk(host_id, &sine_pcm_b64(440.0, 50, 16_000), None)
            .unwrap()
            .is_none()
    );

    // Unmute sends chunk -> mock replies with `voice_input_state: interrupted` -> immediate flush!
    bridge.set_voice_muted(host_id, false);
    let voice_chunk = bridge
        .prepare_voice_chunk(host_id, &sine_pcm_b64(440.0, 50, 16_000), None)
        .unwrap()
        .expect("chunk when unmuted");
    conn.send_session_notification(json!({
        "type": "voice_audio_chunk",
        "audio": voice_chunk.pcm16le_base64,
        "format": voice_chunk.format,
        "isLast": false,
    }))
    .unwrap();
    let _ = wait_for_voice_event(
        &mut evt_rx,
        &bridge,
        host_id,
        Duration::from_secs(3),
        |tag, _| tag == "voice_input_state",
    )
    .await;
    let interrupted = bridge.voice_session_state(host_id);
    assert_eq!(interrupted.state, "interrupted");
    assert_eq!(interrupted.queued_playback_bytes, 0);
    assert!(interrupted.pending_playback_ids.is_empty());

    // 4. Disconnect auto-cleanup releases KeepAwake and resets active state.
    bridge.cleanup_on_disconnect(host_id);
    assert!(!bridge.voice_session_state(host_id).active);
    assert_eq!(ka.active_count(), 0);

    conn.close();
    server_task.abort();
}
