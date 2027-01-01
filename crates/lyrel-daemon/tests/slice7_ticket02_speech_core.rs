//! Black-box unit & integration tests for Slice 7 Ticket 02:
//! PCM16LE audio helpers, hot-switchable speech config (`lyrel.json` + read-only `paseo.json`),
//! `$LYREL_HOME`-confined local model manager + RBAC WS RPCs, isolated `--speech-worker`
//! supervision (including Fake Worker crash isolation, lazy respawn, and ledger cleanup),
//! proxy-routed OpenAI provider (loopback mock HTTP + redirect refusal + secret redaction),
//! and `server_info.capabilities.voice` / `features.speechSettings`.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::proxy::ProxyConfig;
use lyrel_daemon::speech::SpeechService;
use lyrel_daemon::speech::audio::{
    DEFAULT_SAMPLE_RATE_HZ, chunk_buffer, encode_pcm16_mono_wav, float32_to_pcm16le,
    parse_pcm_rate_from_format, parse_pcm16_mono_wav, pcm16le_peak_abs, pcm16le_to_float32,
    resample_pcm16le_mono,
};
use lyrel_daemon::speech::config::{
    Resolvable, SpeechConfig, SpeechConfigResolver, SpeechProviderKind,
};
use lyrel_daemon::speech::local_worker::{LocalSpeechWorkerClient, SpeechWorkerLaunchSpec};
use lyrel_daemon::speech::models::{
    LocalFixtureDownloadSource, LocalSpeechModelManager, SpeechModelError,
};
use lyrel_daemon::speech::openai::OpenAiSpeechProvider;
use lyrel_daemon::speech::provider::{
    SpeechProvider, SttRequest, TtsRequest, TurnDetectionProvider, VadEvent, VadStepRequest,
};
use lyrel_daemon::ws_transport::{ServerTimingConfig, default_server_features};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn make_sine_pcm16le(sample_rate: u32, freq_hz: f32, duration_ms: u32, amplitude: i16) -> Vec<u8> {
    let samples = ((u64::from(sample_rate) * u64::from(duration_ms)) / 1000) as usize;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let t = i as f32 / sample_rate as f32;
        let v = (2.0 * std::f32::consts::PI * freq_hz * t).sin() * f32::from(amplitude);
        out.extend_from_slice(&(v.round() as i16).to_le_bytes());
    }
    out
}

// ── 1. Audio helpers ─────────────────────────────────────────────────────────

#[test]
fn audio_wav_roundtrip_and_strict_rejections() {
    let pcm = make_sine_pcm16le(DEFAULT_SAMPLE_RATE_HZ, 440.0, 50, 8000);
    let wav = encode_pcm16_mono_wav(DEFAULT_SAMPLE_RATE_HZ, &pcm).expect("encode wav");
    let parsed = parse_pcm16_mono_wav(&wav).expect("parse valid wav");
    assert_eq!(parsed.sample_rate, DEFAULT_SAMPLE_RATE_HZ);
    assert_eq!(parsed.channels, 1);
    assert_eq!(parsed.bits_per_sample, 16);
    assert_eq!(parsed.pcm_data, pcm);

    // Non-RIFF header
    let mut bad_riff = wav.clone();
    bad_riff[0..4].copy_from_slice(b"NOPE");
    assert!(parse_pcm16_mono_wav(&bad_riff).is_err());

    // Non-WAVE signature
    let mut bad_wave = wav.clone();
    bad_wave[8..12].copy_from_slice(b"AVI ");
    assert!(parse_pcm16_mono_wav(&bad_wave).is_err());

    // Truncated buffer
    assert!(parse_pcm16_mono_wav(&wav[..10]).is_err());
    assert!(parse_pcm16_mono_wav(&wav[..wav.len() - 4]).is_err());

    // Non-PCM audioFormat (IEEE float = 3)
    let mut float_wav = wav.clone();
    float_wav[20..22].copy_from_slice(&3u16.to_le_bytes());
    assert!(parse_pcm16_mono_wav(&float_wav).is_err());

    // Stereo (channels = 2)
    let mut stereo_wav = wav.clone();
    stereo_wav[22..24].copy_from_slice(&2u16.to_le_bytes());
    assert!(parse_pcm16_mono_wav(&stereo_wav).is_err());

    // 8-bit PCM (bitsPerSample = 8)
    let mut pcm8_wav = wav.clone();
    pcm8_wav[34..36].copy_from_slice(&8u16.to_le_bytes());
    assert!(parse_pcm16_mono_wav(&pcm8_wav).is_err());

    // Odd data byte length
    let mut odd_wav = wav.clone();
    odd_wav.pop();
    let new_riff_size = (odd_wav.len() - 8) as u32;
    odd_wav[4..8].copy_from_slice(&new_riff_size.to_le_bytes());
    let new_data_size = (pcm.len() - 1) as u32;
    odd_wav[40..44].copy_from_slice(&new_data_size.to_le_bytes());
    assert!(parse_pcm16_mono_wav(&odd_wav).is_err());

    // Missing data chunk (header + fmt only)
    let mut fmt_only = Vec::new();
    fmt_only.extend_from_slice(b"RIFF");
    fmt_only.extend_from_slice(&28u32.to_le_bytes());
    fmt_only.extend_from_slice(b"WAVE");
    fmt_only.extend_from_slice(&wav[12..36]);
    assert!(parse_pcm16_mono_wav(&fmt_only).is_err());
}

#[test]
fn audio_format_rate_peak_float_resample_and_chunking() {
    assert_eq!(
        parse_pcm_rate_from_format("audio/pcm;rate=16000;bits=16"),
        Some(16_000)
    );
    assert_eq!(
        parse_pcm_rate_from_format("pcm; RATE = 24000"),
        Some(24_000)
    );
    assert_eq!(parse_pcm_rate_from_format("audio/pcm;rate=0"), None);
    assert_eq!(parse_pcm_rate_from_format("audio/pcm;rate=abc"), None);
    assert_eq!(parse_pcm_rate_from_format("audio/webm"), None);

    // Peak amplitude including i16::MIN (-32768 -> 32768)
    assert_eq!(pcm16le_peak_abs(&[]), 0);
    assert_eq!(pcm16le_peak_abs(&[0, 0, 0xFF]), 0);
    let extremes: Vec<u8> = [i16::MIN, 0i16, 1234i16, i16::MAX]
        .into_iter()
        .flat_map(i16::to_le_bytes)
        .collect();
    assert_eq!(pcm16le_peak_abs(&extremes), 32_768);

    // Exact roundtrip between pcm16le and float32
    let f32s = pcm16le_to_float32(&extremes);
    assert_eq!(f32s[0], -1.0);
    let back = float32_to_pcm16le(&f32s);
    assert_eq!(back, extremes);
    assert_eq!(float32_to_pcm16le(&[f32::NAN]), vec![0, 0]);
    assert_eq!(
        float32_to_pcm16le(&[2.5, -2.5]),
        [i16::MAX, i16::MIN]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>()
    );

    // Resampling 48kHz -> 16kHz preserves duration within 1 sample
    let pcm_48k = make_sine_pcm16le(48_000, 440.0, 100, 10_000);
    let pcm_16k = resample_pcm16le_mono(&pcm_48k, 48_000, 16_000).expect("resample 48k->16k");
    assert!(((pcm_16k.len() / 2) as isize - 1600).abs() <= 1);
    assert_eq!(
        resample_pcm16le_mono(&pcm_16k, 16_000, 16_000).unwrap(),
        pcm_16k
    );
    assert!(resample_pcm16le_mono(&pcm_16k, 0, 16_000).is_err());
    assert!(resample_pcm16le_mono(&[0, 1, 2], 16_000, 24_000).is_err());

    // Chunking
    assert_eq!(
        chunk_buffer(&[1, 2, 3, 4, 5], 2),
        vec![vec![1, 2], vec![3, 4], vec![5]]
    );
    assert!(chunk_buffer(&[1, 2, 3], 0).is_empty());
    assert!(chunk_buffer(&[], 4).is_empty());
}

// ── 2. Config defaults, hot-switch, legacy fallback & redaction ──────────────

#[test]
fn speech_config_defaults_hot_switch_legacy_fallback_and_redaction() {
    let home = TempDir::new().expect("temp LYREL_HOME");
    let legacy_path = home.path().join("paseo.json");
    let legacy_content = json!({
        "speech": {
            "dictation": {
                "provider": "openai"
            },
            "openai": {
                "apiKey": "sk-legacy-secret-do-not-leak"
            }
        },
        "unknownSibling": { "keepMe": 42 }
    });
    let legacy_bytes = serde_json::to_vec_pretty(&legacy_content).unwrap();
    fs::write(&legacy_path, &legacy_bytes).expect("write legacy paseo.json");

    // Fresh default store (no legacy file)
    let clean_home = TempDir::new().expect("clean temp home");
    let clean_store = Arc::new(lyrel_daemon::daemon_config::DaemonConfigStore::open(
        clean_home.path(),
    ));
    let clean_resolver = SpeechConfigResolver::new(clean_store);
    let defaults = clean_resolver.resolve();
    assert!(defaults.dictation_enabled);
    assert_eq!(defaults.dictation_provider, SpeechProviderKind::Local);
    assert!(!defaults.voice_mode_enabled);
    assert_eq!(defaults.voice_turn_detection, SpeechProviderKind::Local);
    assert_eq!(defaults.voice_stt, SpeechProviderKind::Local);
    assert_eq!(defaults.voice_tts, SpeechProviderKind::Local);

    // Store with legacy fallback
    let store = Arc::new(lyrel_daemon::daemon_config::DaemonConfigStore::open(
        home.path(),
    ));
    let resolver = SpeechConfigResolver::new(Arc::clone(&store));
    let initial = resolver.resolve();
    assert!(initial.dictation_enabled);
    assert_eq!(initial.dictation_provider, SpeechProviderKind::OpenAi);
    assert!(!initial.voice_mode_enabled);
    assert_eq!(
        initial.openai_api_key.as_deref(),
        Some("sk-legacy-secret-do-not-leak")
    );

    // Secret never appears in Debug or redacted summary
    let debug_str = format!("{initial:?}");
    let summary_str = resolver.resolve().to_redacted_summary().to_string();
    assert!(!debug_str.contains("sk-legacy-secret-do-not-leak"));
    assert!(!summary_str.contains("sk-legacy-secret-do-not-leak"));
    assert_eq!(
        initial.to_redacted_summary()["openai"]["apiKeyConfigured"],
        json!(true)
    );

    // Hot-switch via apply_patch writes atomically to lyrel.json, keeps unknownSibling, never mutates paseo.json
    let updated = resolver
        .apply_patch(&json!({
            "speech": {
                "voice": {
                    "enabled": true,
                    "tts": "openai"
                }
            }
        }))
        .expect("apply patch");
    assert!(updated.voice_mode_enabled);
    assert_eq!(updated.voice_tts, SpeechProviderKind::OpenAi);
    assert!(resolver.resolve().voice_mode_enabled);
    assert_eq!(store.get()["unknownSibling"]["keepMe"], json!(42));
    assert!(home.path().join("lyrel.json").is_file());
    assert_eq!(fs::read(&legacy_path).unwrap(), legacy_bytes);

    // Clearing openai_api_key via update(None) emits null and persists across reload
    let cleared_store_home = TempDir::new().expect("clear key home");
    let clear_store = Arc::new(lyrel_daemon::daemon_config::DaemonConfigStore::open(
        cleared_store_home.path(),
    ));
    let clear_resolver = SpeechConfigResolver::new(clear_store);
    let saved = clear_resolver
        .update(&SpeechConfig {
            openai_api_key: Some("sk-temp-save-and-clear".to_owned()),
            ..SpeechConfig::default()
        })
        .expect("save api key");
    assert_eq!(
        saved.openai_api_key.as_deref(),
        Some("sk-temp-save-and-clear")
    );

    let cleared = clear_resolver
        .update(&SpeechConfig {
            openai_api_key: None,
            ..saved
        })
        .expect("clear api key");
    assert!(cleared.openai_api_key.is_none());
    assert!(clear_resolver.resolve().openai_api_key.is_none());

    let reloaded_store = Arc::new(lyrel_daemon::daemon_config::DaemonConfigStore::open(
        cleared_store_home.path(),
    ));
    let reloaded_resolver = SpeechConfigResolver::new(reloaded_store);
    assert!(reloaded_resolver.resolve().openai_api_key.is_none());
    assert_eq!(
        reloaded_resolver.resolve().to_redacted_summary()["openai"]["apiKeyConfigured"],
        json!(false)
    );
}

// ── 3. Isolated local worker + Fake Worker crash/respawn/ledger cleanup ──────

fn create_fake_speech_worker_script(dir: &Path, crash_marker: &Path) -> SpeechWorkerLaunchSpec {
    #[cfg(windows)]
    {
        let script = dir.join("fake-speech-worker.ps1");
        let marker_escaped = crash_marker.to_string_lossy().replace('\'', "''");
        let body = format!(
            r#"$ErrorActionPreference = 'Stop'
$marker = '{marker_escaped}'
$reader = [Console]::In
while ($null -ne ($line = $reader.ReadLine())) {{
    if ([string]::IsNullOrWhiteSpace($line)) {{ continue }}
    $req = $line | ConvertFrom-Json
    switch ($req.type) {{
        'health' {{
            $resp = @{{ status = 'ok'; id = $req.id; result = @{{ backend = 'fake'; pid = $PID }} }} | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }}
        'stt' {{
            if (-not (Test-Path $marker)) {{
                Set-Content -Path $marker -Value 'crashed-once'
                [Environment]::Exit(42)
            }}
            $resp = @{{ status = 'ok'; id = $req.id; result = @{{ text = 'recovered from crash'; language = 'en' }} }} | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }}
        'tts' {{
            $b64 = [Convert]::ToBase64String([byte[]](0,0,16,0,32,0,0,0))
            $resp = @{{ status = 'ok'; id = $req.id; result = @{{ audio_b64 = $b64; sample_rate = 16000; format = 'audio/pcm;rate=16000;bits=16' }} }} | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }}
        'vad_step' {{
            $resp = @{{ status = 'ok'; id = $req.id; result = @{{ probability = 0.9; is_speech = $true; event = 'speech_started' }} }} | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }}
        'shutdown' {{
            $resp = @{{ status = 'ok'; id = $req.id; result = @{{ ok = $true }} }} | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
            break
        }}
    }}
}}
"#
        );
        fs::write(&script, body).expect("write fake ps1 worker");
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let ps_exe = Path::new(&sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        SpeechWorkerLaunchSpec {
            program: ps_exe.to_string_lossy().into_owned(),
            args: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-ExecutionPolicy".to_owned(),
                "Bypass".to_owned(),
                "-File".to_owned(),
                script.to_string_lossy().into_owned(),
            ],
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake-speech-worker.sh");
        let body = format!(
            r#"#!/usr/bin/env sh
marker="{}"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"health"'*)
      printf '{{"status":"ok","id":"%s","result":{{"backend":"fake","pid":%s}}}}\n' "$id" "$$"
      ;;
    *'"type":"stt"'*)
      if [ ! -f "$marker" ]; then
        echo crashed > "$marker"
        exit 42
      fi
      printf '{{"status":"ok","id":"%s","result":{{"text":"recovered from crash","language":"en"}}}}\n' "$id"
      ;;
    *'"type":"tts"'*)
      printf '{{"status":"ok","id":"%s","result":{{"audio_b64":"AAAQACAA","sample_rate":16000,"format":"audio/pcm;rate=16000;bits=16"}}}}\n' "$id"
      ;;
    *'"type":"vad_step"'*)
      printf '{{"status":"ok","id":"%s","result":{{"probability":0.9,"is_speech":true,"event":"speech_started"}}}}\n' "$id"
      ;;
    *'"type":"shutdown"'*)
      printf '{{"status":"ok","id":"%s","result":{{"ok":true}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
            crash_marker.display()
        );
        fs::write(&script, body).expect("write fake sh worker");
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
        SpeechWorkerLaunchSpec {
            program: script.to_string_lossy().into_owned(),
            args: Vec::new(),
        }
    }
}

#[tokio::test]
async fn fake_worker_normal_crash_isolation_lazy_respawn_and_ledger_cleanup() {
    let home = TempDir::new().expect("temp LYREL_HOME");
    let crash_marker = home.path().join("crashed.marker");
    let spec = create_fake_speech_worker_script(home.path(), &crash_marker);
    let ledger = Arc::new(ManagedProcessLedger::system(home.path()));
    let client = LocalSpeechWorkerClient::with_launch_spec(
        home.path().to_path_buf(),
        Arc::clone(&ledger),
        spec,
    )
    .with_request_timeout(Duration::from_secs(10));

    // 1. Normal health, TTS, and VAD
    let h1 = client.health().await.expect("initial health");
    assert_eq!(h1["backend"], "fake");
    let pid1 = client.worker_pid().await.expect("pid1");
    assert_eq!(ledger.list().len(), 1);
    assert_eq!(ledger.list()[0].pid, pid1);
    assert_eq!(ledger.list()[0].owner.provider, "speech");

    let tts = client
        .synthesize(TtsRequest {
            text: "hello".to_owned(),
            voice: None,
            sample_rate: 16_000,
        })
        .await
        .expect("tts ok");
    assert_eq!(tts.sample_rate, 16_000);
    assert_eq!(tts.provider, SpeechProviderKind::Local);

    let vad = client
        .vad_step(VadStepRequest {
            audio_pcm16le: vec![0, 0, 16, 0],
            sample_rate: 16_000,
            reset: true,
            session_key: None,
        })
        .await
        .expect("vad ok");
    assert!(vad.is_speech);
    assert_eq!(vad.event, VadEvent::SpeechStarted);

    // 2. Crash on first STT: host survives, error is recoverable, ledger cleaned up
    let err = client
        .transcribe(SttRequest {
            audio_pcm16le: make_sine_pcm16le(16_000, 440.0, 20, 4000),
            sample_rate: 16_000,
            language: Some("en".to_owned()),
            prompt: None,
        })
        .await
        .expect_err("first stt should crash fake worker");
    assert_eq!(err.code, "speech_worker_crashed");
    assert!(err.retryable);
    assert!(client.worker_pid().await.is_none());
    assert!(ledger.list().is_empty());

    // 3. Lazy respawn on next request succeeds with a fresh PID
    let stt = client
        .transcribe(SttRequest {
            audio_pcm16le: make_sine_pcm16le(16_000, 440.0, 20, 4000),
            sample_rate: 16_000,
            language: Some("en".to_owned()),
            prompt: None,
        })
        .await
        .expect("second stt should respawn and succeed");
    assert_eq!(stt.text, "recovered from crash");
    let pid2 = client.worker_pid().await.expect("pid2");
    assert_ne!(pid1, pid2);
    assert_eq!(ledger.list().len(), 1);

    // 4. Clean shutdown removes ledger entry
    client.shutdown().await;
    assert!(client.worker_pid().await.is_none());
    assert!(ledger.list().is_empty());
}

#[tokio::test]
async fn real_builtin_speech_worker_health_vad_and_honest_stt_error() {
    let bin_path = env!("CARGO_BIN_EXE_lyrel-daemon");
    let home = TempDir::new().expect("temp LYREL_HOME");
    let ledger = Arc::new(ManagedProcessLedger::system(home.path()));
    let spec = SpeechWorkerLaunchSpec {
        program: bin_path.to_owned(),
        args: vec![
            "--speech-worker".to_owned(),
            "--home".to_owned(),
            home.path().to_string_lossy().into_owned(),
        ],
    };
    let client = LocalSpeechWorkerClient::with_launch_spec(
        home.path().to_path_buf(),
        Arc::clone(&ledger),
        spec,
    );

    let health = client.health().await.expect("real worker health");
    assert_eq!(health["backend"], "sherpa-onnx-stub");
    assert_eq!(health["sherpaLinked"], false);

    // Silence -> Silence, Loud -> SpeechStarted, Silence -> SpeechStopped
    let s1 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: vec![0u8; 320],
            sample_rate: 16_000,
            reset: true,
            session_key: None,
        })
        .await
        .unwrap();
    assert_eq!(s1.event, VadEvent::Silence);

    let s2 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: make_sine_pcm16le(16_000, 440.0, 20, 5000),
            sample_rate: 16_000,
            reset: false,
            session_key: None,
        })
        .await
        .unwrap();
    assert_eq!(s2.event, VadEvent::SpeechStarted);

    let s3 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: vec![0u8; 320],
            sample_rate: 16_000,
            reset: false,
            session_key: None,
        })
        .await
        .unwrap();
    assert_eq!(s3.event, VadEvent::SpeechStopped);

    // Concurrent session keys must NOT clobber each other's in_speech transitions.
    let loud = make_sine_pcm16le(16_000, 440.0, 20, 5000);
    let silence = vec![0u8; 320];
    let a1 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: loud.clone(),
            sample_rate: 16_000,
            reset: true,
            session_key: Some("session-a".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(a1.event, VadEvent::SpeechStarted);

    let b1 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: loud.clone(),
            sample_rate: 16_000,
            reset: true,
            session_key: Some("session-b".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(b1.event, VadEvent::SpeechStarted);

    let a2 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: loud,
            sample_rate: 16_000,
            reset: false,
            session_key: Some("session-a".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(a2.event, VadEvent::VoiceActive);

    let b2 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: silence.clone(),
            sample_rate: 16_000,
            reset: false,
            session_key: Some("session-b".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(b2.event, VadEvent::SpeechStopped);

    let a3 = client
        .vad_step(VadStepRequest {
            audio_pcm16le: silence,
            sample_rate: 16_000,
            reset: false,
            session_key: Some("session-a".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(a3.event, VadEvent::SpeechStopped);

    // Missing model reports model_not_downloaded
    let err = client
        .transcribe(SttRequest {
            audio_pcm16le: vec![0u8; 320],
            sample_rate: 16_000,
            language: None,
            prompt: None,
        })
        .await
        .expect_err("missing model");
    assert_eq!(err.code, "model_not_downloaded");

    client.shutdown().await;
    assert!(ledger.list().is_empty());

    // External LYREL_SPEECH_STT_CMD requires model presence on disk first, then executes in isolation.
    let ext_home = TempDir::new().expect("temp ext LYREL_HOME");
    let ext_ledger = Arc::new(ManagedProcessLedger::system(ext_home.path()));
    let ext_cmd_spec = create_external_stt_cmd_script(ext_home.path());
    let ext_spec = SpeechWorkerLaunchSpec {
        program: bin_path.to_owned(),
        args: vec![
            "--speech-worker".to_owned(),
            "--home".to_owned(),
            ext_home.path().to_string_lossy().into_owned(),
        ],
    };
    let ext_client = LocalSpeechWorkerClient::with_launch_spec(
        ext_home.path().to_path_buf(),
        Arc::clone(&ext_ledger),
        ext_spec,
    )
    .with_stt_command(Some(ext_cmd_spec));

    // Even with LYREL_SPEECH_STT_CMD configured, absent parakeet-stt.onnx still yields model_not_downloaded.
    let missing_with_cmd = ext_client
        .transcribe(SttRequest {
            audio_pcm16le: make_sine_pcm16le(16_000, 440.0, 20, 5000),
            sample_rate: 16_000,
            language: Some("en".to_owned()),
            prompt: Some("LyrelExternal".to_owned()),
        })
        .await
        .expect_err("model_not_downloaded before external cmd");
    assert_eq!(missing_with_cmd.code, "model_not_downloaded");

    // Once parakeet-stt.onnx is present under $LYREL_HOME/speech/models, external STT command runs.
    let ext_models_dir = ext_home.path().join("speech").join("models");
    fs::create_dir_all(&ext_models_dir).unwrap();
    fs::write(ext_models_dir.join("parakeet-stt.onnx"), b"stub-model").unwrap();

    let ext_ok = ext_client
        .transcribe(SttRequest {
            audio_pcm16le: make_sine_pcm16le(16_000, 440.0, 20, 5000),
            sample_rate: 16_000,
            language: Some("en".to_owned()),
            prompt: Some("LyrelExternal".to_owned()),
        })
        .await
        .expect("external stt cmd succeeds with model present");
    assert_eq!(ext_ok.text, "external-stt rate=16000 prompt=LyrelExternal");
    assert_eq!(ext_ok.provider, SpeechProviderKind::Local);

    ext_client.shutdown().await;
    assert!(ext_ledger.list().is_empty());
}

fn create_external_stt_cmd_script(dir: &Path) -> String {
    #[cfg(windows)]
    {
        let script = dir.join("ext-stt.ps1");
        let body = r#"$ErrorActionPreference = 'Stop'
$raw = [Console]::In.ReadToEnd()
$req = $raw | ConvertFrom-Json
if (-not (Test-Path $env:LYREL_SPEECH_MODEL_PATH)) {
    throw "missing LYREL_SPEECH_MODEL_PATH"
}
$text = "external-stt rate=$($req.sample_rate) prompt=$($req.prompt)"
$resp = @{ text = $text; language = 'en' } | ConvertTo-Json -Compress
[Console]::Out.WriteLine($resp)
"#;
        fs::write(&script, body).expect("write ext-stt.ps1");
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let ps_exe = Path::new(&sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        format!(
            "\"{}\" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
            ps_exe.display(),
            script.display()
        )
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("ext-stt.sh");
        let body = r#"#!/usr/bin/env sh
if [ ! -f "$LYREL_SPEECH_MODEL_PATH" ]; then
  exit 2
fi
line=$(cat)
sr=$(printf '%s' "$line" | sed -n 's/.*"sample_rate":\([0-9]*\).*/\1/p')
prompt=$(printf '%s' "$line" | sed -n 's/.*"prompt":"\([^"]*\)".*/\1/p')
printf '{"text":"external-stt rate=%s prompt=%s","language":"en"}\n' "$sr" "$prompt"
"#;
        fs::write(&script, body).expect("write ext-stt.sh");
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
        format!("\"{}\"", script.display())
    }
}

// ── 4. OpenAI provider against loopback mock HTTP ────────────────────────────

async fn spawn_mock_openai_server(mode: &'static str) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let Ok(n) = stream.read(&mut tmp).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
            };
            let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let content_len = headers
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body_received = buf.len() - (header_end + 4);
            while body_received < content_len {
                let Ok(n) = stream.read(&mut tmp).await else {
                    break;
                };
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                body_received += n;
            }

            let req_line = headers.lines().next().unwrap_or("");
            let auth_ok = headers.lines().any(|l| {
                l.to_ascii_lowercase()
                    .starts_with("authorization: bearer sk-test-mock-key")
            });

            let (status, content_type, resp_body, extra_hdr): (&str, &str, Vec<u8>, &str) =
                match mode {
                    "ok" if !auth_ok => (
                        "401 Unauthorized",
                        "application/json",
                        br#"{"error":"bad key sk-test-mock-key"}"#.to_vec(),
                        "",
                    ),
                    "keyless_local" if req_line.contains("/audio/transcriptions") => {
                        let has_auth = headers
                            .lines()
                            .any(|l| l.to_ascii_lowercase().starts_with("authorization:"));
                        assert!(
                            !has_auth,
                            "keyless local OpenAI-compatible server must not receive Authorization"
                        );
                        let body_str = String::from_utf8_lossy(&buf[header_end + 4..]);
                        assert!(body_str.contains("whisper-local-v3"));
                        (
                            "200 OK",
                            "application/json",
                            br#"{"text":"hello from local keyless whisper","language":"en"}"#.to_vec(),
                            "",
                        )
                    }
                    "ok" if req_line.contains("/audio/transcriptions") => {
                        let body_str = String::from_utf8_lossy(&buf[header_end + 4..]);
                        assert!(body_str.contains("name=\"prompt\""));
                        assert!(body_str.contains("LyrelDaemon"));
                        (
                            "200 OK",
                            "application/json",
                            br#"{"text":"hello from mock openai","language":"en"}"#.to_vec(),
                            "",
                        )
                    }
                    "ok" if req_line.contains("/audio/speech") => {
                        let pcm_24k = make_sine_pcm16le(24_000, 440.0, 50, 6000);
                        ("200 OK", "application/octet-stream", pcm_24k, "")
                    }
                    "redirect" => (
                        "302 Found",
                        "text/plain",
                        b"redirected".to_vec(),
                        "Location: http://127.0.0.1:9/leak\r\n",
                    ),
                    "error_with_key" => (
                        "500 Internal Server Error",
                        "application/json",
                        br#"{"error":"failed with sk-test-mock-key"}"#.to_vec(),
                        "",
                    ),
                    _ => ("404 Not Found", "text/plain", b"not found".to_vec(), ""),
                };

            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra_hdr}Connection: close\r\n\r\n",
                resp_body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(&resp_body).await;
            let _ = stream.flush().await;
        }
    });
    (addr, handle)
}

#[tokio::test]
async fn openai_provider_loopback_success_redirect_refusal_and_key_redaction() {
    let (addr, server_handle) = spawn_mock_openai_server("ok").await;
    let home = TempDir::new().unwrap();
    let store = Arc::new(lyrel_daemon::daemon_config::DaemonConfigStore::open(
        home.path(),
    ));
    let resolver = Arc::new(SpeechConfigResolver::new(store));

    // Missing API key fails cleanly
    let provider = OpenAiSpeechProvider::new(Arc::clone(&resolver), ProxyConfig::default());
    let missing_err = provider
        .transcribe(SttRequest {
            audio_pcm16le: vec![0u8; 320],
            sample_rate: 16_000,
            language: None,
            prompt: None,
        })
        .await
        .expect_err("missing key");
    assert_eq!(missing_err.code, "missing_api_key");

    // Configure loopback base URL + mock key
    resolver
        .update(&SpeechConfig {
            dictation_provider: SpeechProviderKind::OpenAi,
            openai_base_url: format!("http://{addr}/v1"),
            openai_api_key: Some("sk-test-mock-key".to_owned()),
            ..SpeechConfig::default()
        })
        .expect("update config");

    // STT success with prompt forwarding
    let stt = provider
        .transcribe(SttRequest {
            audio_pcm16le: make_sine_pcm16le(16_000, 440.0, 50, 5000),
            sample_rate: 16_000,
            language: Some("en".to_owned()),
            prompt: Some("LyrelDaemon".to_owned()),
        })
        .await
        .expect("mock openai stt");
    assert_eq!(stt.text, "hello from mock openai");
    assert_eq!(stt.provider, SpeechProviderKind::OpenAi);

    // TTS success resamples 24kHz -> 16kHz
    let tts = provider
        .synthesize(TtsRequest {
            text: "hi".to_owned(),
            voice: Some("nova".to_owned()),
            sample_rate: 16_000,
        })
        .await
        .expect("mock openai tts");
    assert_eq!(tts.sample_rate, 16_000);
    assert!(((tts.audio_pcm16le.len() / 2) as isize - 800).abs() <= 1);

    // Error path redacts key
    let (err_addr, err_handle) = spawn_mock_openai_server("error_with_key").await;
    resolver
        .apply_patch(
            &json!({ "speech": { "openai": { "baseUrl": format!("http://{err_addr}/v1") } } }),
        )
        .unwrap();
    let http_err = provider
        .synthesize(TtsRequest {
            text: "hi".to_owned(),
            voice: None,
            sample_rate: 16_000,
        })
        .await
        .expect_err("500 error");
    assert_eq!(http_err.code, "openai_http_error");
    assert!(!http_err.to_string().contains("sk-test-mock-key"));

    // Redirect refused (prevents Authorization leakage)
    let (redir_addr, redir_handle) = spawn_mock_openai_server("redirect").await;
    resolver
        .apply_patch(
            &json!({ "speech": { "openai": { "baseUrl": format!("http://{redir_addr}/v1") } } }),
        )
        .unwrap();
    let redir_err = provider
        .synthesize(TtsRequest {
            text: "hi".to_owned(),
            voice: None,
            sample_rate: 16_000,
        })
        .await
        .expect_err("redirect refused");
    assert_eq!(redir_err.code, "openai_redirect_refused");

    server_handle.abort();
    err_handle.abort();
    redir_handle.abort();

    // Hot-reload to keyless local OpenAI-compatible STT endpoint with custom sttModel.
    let (local_addr, local_handle) = spawn_mock_openai_server("keyless_local").await;
    resolver
        .apply_patch(&json!({
            "speech": {
                "openai": {
                    "baseUrl": format!("http://{local_addr}/v1"),
                    "apiKey": null,
                    "sttModel": "whisper-local-v3"
                }
            }
        }))
        .unwrap();
    let local_stt = provider
        .transcribe(SttRequest {
            audio_pcm16le: make_sine_pcm16le(16_000, 440.0, 50, 5000),
            sample_rate: 16_000,
            language: Some("en".to_owned()),
            prompt: None,
        })
        .await
        .expect("keyless local openai-compatible stt");
    assert_eq!(local_stt.text, "hello from local keyless whisper");
    local_handle.abort();
}

// ── 5. Real Daemon WS E2E: server_info, models RBAC, path traversal, offline fixture ─

struct TestDaemon {
    _home: TempDir,
    _fixtures: TempDir,
    server: DaemonHttpServer,
    state: Arc<SharedDaemonState>,
    addr: SocketAddr,
}

impl TestDaemon {
    async fn start() -> Self {
        let home = TempDir::new().expect("temp LYREL_HOME");
        let fixtures = TempDir::new().expect("temp fixtures");
        fs::write(
            fixtures.path().join("silero_vad.onnx"),
            b"fake-silero-vad-bytes",
        )
        .unwrap();
        fs::write(
            fixtures.path().join("parakeet-stt.onnx"),
            b"fake-parakeet-bytes",
        )
        .unwrap();

        let home_path: PathBuf = home.path().to_path_buf();
        let db = Arc::new(DaemonDatabase::open(&home_path.join("lyrel.db")).expect("open db"));
        let keypair = DaemonKeyPair::load_or_generate(&home_path).expect("keypair");
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home_path.clone(),
            "srv_speech_test".to_owned(),
            keypair,
            limiter,
            Arc::new(NoopSignInPluginHook),
        ));
        let base_state = SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home_path.clone(),
        )
        .expect("init state");

        let fixture_models = Arc::new(LocalSpeechModelManager::with_source(
            &home_path,
            Arc::new(LocalFixtureDownloadSource::new(fixtures.path())),
        ));
        let custom_speech = Arc::new(
            SpeechService::new(
                home_path,
                Arc::clone(&base_state.daemon_config),
                Arc::clone(&base_state.managed_processes),
                ProxyConfig::default(),
            )
            .with_models(fixture_models),
        );
        let state = Arc::new(base_state.with_speech(custom_speech));
        let server = DaemonHttpServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            Arc::clone(&state),
            HttpServerConfig {
                server_id: "srv_speech_test".to_owned(),
                worker_pid: std::process::id(),
                allowed_hosts: HashSet::new(),
                allowed_origins: HashSet::new(),
                bearer_token: None,
                internal_token: None,
                ws_timing: ServerTimingConfig::default(),
                static_dir: None,
            },
        )
        .await
        .expect("bind daemon");
        let addr = server.local_addr();
        Self {
            _home: home,
            _fixtures: fixtures,
            server,
            state,
            addr,
        }
    }

    async fn shutdown(self) {
        self.server.shutdown().await;
    }
}

async fn open_ws_owner(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("connect ws");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    loop {
        let Some(Ok(Message::Text(txt))) = ws.next().await else {
            panic!("WS closed before server_info");
        };
        let env: Value = serde_json::from_str(&txt).unwrap();
        if env["type"] == "session" && env["message"]["payload"]["status"] == "server_info" {
            return (ws, env["message"].clone());
        }
    }
}

async fn open_ws_with_device(
    addr: SocketAddr,
    client_id: &str,
    seed: &[u8; 32],
    invite: &str,
) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("connect ws");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "device": {
            "alg": "ed25519",
            "publicKeyB64": ed25519_public_key_b64(seed),
            "label": client_id,
        },
        "invite": invite,
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let Some(Ok(Message::Text(chal_txt))) = ws.next().await else {
        panic!("WS closed before hello.challenge");
    };
    let challenge: Value = serde_json::from_str(&chal_txt).unwrap();
    assert_eq!(challenge["type"], "hello.challenge");
    let sig = sign_device_auth(
        seed,
        challenge["serverId"].as_str().unwrap(),
        challenge["daemonPublicKeyB64"].as_str().unwrap(),
        challenge["nonce"].as_str().unwrap(),
    );
    ws.send(Message::Text(
        json!({
            "type": "hello.proof",
            "alg": "ed25519",
            "signatureB64": sig,
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    loop {
        let Some(Ok(Message::Text(txt))) = ws.next().await else {
            panic!("WS closed before server_info");
        };
        let env: Value = serde_json::from_str(&txt).unwrap();
        if env["type"] == "session" && env["message"]["payload"]["status"] == "server_info" {
            return (ws, env["message"].clone());
        }
    }
}

async fn send_session(ws: &mut WsStream, msg: Value) {
    let env = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
}

async fn recv_session_matching<F>(ws: &mut WsStream, pred: F) -> Value
where
    F: Fn(&Value) -> bool,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(Ok(Message::Text(txt))) = ws.next().await else {
                panic!("WS closed while waiting for matching frame");
            };
            let env: Value = serde_json::from_str(&txt).unwrap();
            if env["type"] == "session" && pred(&env["message"]) {
                return env["message"].clone();
            }
        }
    })
    .await
    .expect("timed out waiting for WS response")
}

#[tokio::test]
async fn daemon_ws_server_info_models_rbac_traversal_and_offline_fixture() {
    assert_eq!(default_server_features().speech_settings, Some(true));

    let d = TestDaemon::start().await;

    // Connect initial owner session, enroll a Viewer device via invitation.
    let (mut init_owner_ws, init_owner_info) = open_ws_owner(d.addr, "owner-init").await;
    assert_eq!(
        init_owner_info["payload"]["features"]["speechSettings"],
        true
    );
    assert_eq!(
        init_owner_info["payload"]["capabilities"]["voice"],
        json!({ "dictation": true, "voice": false })
    );

    send_session(
        &mut init_owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "inv-vw",
            "targetKind": "new_account",
            "targetLabel": "Viewer Speech",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    let vw_inv = recv_session_matching(&mut init_owner_ws, |m| {
        m["type"] == "access.invitation.create.response" && m["payload"]["requestId"] == "inv-vw"
    })
    .await;
    let viewer_token = vw_inv["payload"]["token"].as_str().unwrap().to_owned();

    let (mut viewer_ws, viewer_info) =
        open_ws_with_device(d.addr, "viewer-speech", &[0x51u8; 32], &viewer_token).await;
    assert_eq!(viewer_info["payload"]["features"]["speechSettings"], true);
    assert_eq!(
        viewer_info["payload"]["capabilities"]["voice"],
        json!({ "dictation": true, "voice": false })
    );

    // Viewer (DaemonRead) can list local models
    send_session(
        &mut viewer_ws,
        json!({
            "type": "speech.local_models.list.request",
            "requestId": "v_list"
        }),
    )
    .await;
    let v_list = recv_session_matching(&mut viewer_ws, |m| {
        m["type"] == "speech.local_models.list.response" && m["payload"]["requestId"] == "v_list"
    })
    .await;
    let models = v_list["payload"]["models"].as_array().unwrap();
    assert_eq!(models.len(), 3);
    assert!(models.iter().all(|m| m["status"] == "not_downloaded"));

    // Viewer (no DaemonManage) is denied download and delete
    send_session(
        &mut viewer_ws,
        json!({
            "type": "speech.local_models.download.request",
            "requestId": "v_dl",
            "modelId": "silero-vad"
        }),
    )
    .await;
    let v_dl_err = recv_session_matching(&mut viewer_ws, |m| {
        m["type"] == "rpc_error" && m["payload"]["requestId"] == "v_dl"
    })
    .await;
    assert_eq!(v_dl_err["payload"]["code"], "permission_denied");

    send_session(
        &mut viewer_ws,
        json!({
            "type": "speech.local_models.delete.request",
            "requestId": "v_del",
            "modelId": "silero-vad"
        }),
    )
    .await;
    let v_del_err = recv_session_matching(&mut viewer_ws, |m| {
        m["type"] == "rpc_error" && m["payload"]["requestId"] == "v_del"
    })
    .await;
    assert_eq!(v_del_err["payload"]["code"], "permission_denied");

    // Hot-switch voice mode on, reconnect as Owner, verify capabilities.voice updates
    d.state
        .speech
        .config
        .apply_patch(&json!({ "speech": { "voice": { "enabled": true } } }))
        .expect("enable voice mode");
    let (mut owner_ws, owner_info) = open_ws_owner(d.addr, "owner-after-hot-switch").await;
    assert_eq!(
        owner_info["payload"]["capabilities"]["voice"],
        json!({ "dictation": true, "voice": true })
    );

    // Path traversal & invalid model IDs rejected with rpc_error
    for bad_id in [
        "../secret",
        "..\\secret",
        "parakeet/../../x",
        "unknown-model",
        "",
    ] {
        let req_id = format!("bad_{}", uuid::Uuid::new_v4().simple());
        send_session(
            &mut owner_ws,
            json!({
                "type": "speech.local_models.download.request",
                "requestId": req_id,
                "modelId": bad_id
            }),
        )
        .await;
        let err = recv_session_matching(&mut owner_ws, |m| {
            m["type"] == "rpc_error" && m["payload"]["requestId"] == req_id
        })
        .await;
        assert_eq!(err["payload"]["code"], "invalid_model_id");
    }

    // Unit guard check on model manager directly
    assert!(matches!(
        d.state.speech.models.model_path("../escape"),
        Err(SpeechModelError::InvalidModelId(_))
    ));

    // Owner downloads silero-vad from offline fixture -> ready -> deletes -> not_downloaded
    send_session(
        &mut owner_ws,
        json!({
            "type": "speech.local_models.download.request",
            "requestId": "o_dl",
            "modelId": "silero-vad"
        }),
    )
    .await;
    let o_dl = recv_session_matching(&mut owner_ws, |m| {
        m["type"] == "speech.local_models.download.response" && m["payload"]["requestId"] == "o_dl"
    })
    .await;
    assert_eq!(o_dl["payload"]["ok"], true);
    assert_eq!(o_dl["payload"]["model"]["status"], "ready");
    assert_eq!(
        o_dl["payload"]["model"]["sizeBytes"],
        b"fake-silero-vad-bytes".len()
    );

    send_session(
        &mut owner_ws,
        json!({
            "type": "speech.local_models.delete.request",
            "requestId": "o_del",
            "modelId": "silero-vad"
        }),
    )
    .await;
    let o_del = recv_session_matching(&mut owner_ws, |m| {
        m["type"] == "speech.local_models.delete.response" && m["payload"]["requestId"] == "o_del"
    })
    .await;
    assert_eq!(o_del["payload"]["ok"], true);

    send_session(
        &mut owner_ws,
        json!({
            "type": "speech.local_models.list.request",
            "requestId": "o_list_after"
        }),
    )
    .await;
    let o_list_after = recv_session_matching(&mut owner_ws, |m| {
        m["type"] == "speech.local_models.list.response"
            && m["payload"]["requestId"] == "o_list_after"
    })
    .await;
    let silero = o_list_after["payload"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "silero-vad")
        .unwrap();
    assert_eq!(silero["status"], "not_downloaded");

    // Realtime voice RPC is now wired (Ticket 04): enabling with missing local models returns
    // `set_voice_mode_response` with stable recoverable error code `missing_local_models`.
    send_session(
        &mut owner_ws,
        json!({
            "type": "set_voice_mode",
            "requestId": "svm_1",
            "enabled": true
        }),
    )
    .await;
    let svm_resp = recv_session_matching(&mut owner_ws, |m| {
        m["type"] == "set_voice_mode_response" && m["payload"]["requestId"] == "svm_1"
    })
    .await;
    assert_eq!(svm_resp["payload"]["enabled"], false);
    assert_eq!(svm_resp["payload"]["errorCode"], "missing_local_models");

    d.shutdown().await;
}

#[tokio::test]
async fn worker_oversized_response_triggers_protocol_error_and_cleans_up() {
    let home = TempDir::new().expect("temp LYREL_HOME");
    let ledger = Arc::new(ManagedProcessLedger::system(home.path()));

    #[cfg(windows)]
    let spec = {
        let script = home.path().join("fake-oversized-worker.ps1");
        let body = r#"$ErrorActionPreference = 'Stop'
$reader = [Console]::In
while ($null -ne ($line = $reader.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $big = 'x' * 17000000
    [Console]::Out.WriteLine($big)
    [Console]::Out.Flush()
}
"#;
        fs::write(&script, body).expect("write oversized ps1 worker");
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let ps_exe = Path::new(&sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        SpeechWorkerLaunchSpec {
            program: ps_exe.to_string_lossy().into_owned(),
            args: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-ExecutionPolicy".to_owned(),
                "Bypass".to_owned(),
                "-File".to_owned(),
                script.to_string_lossy().into_owned(),
            ],
        }
    };
    #[cfg(unix)]
    let spec = {
        use std::os::unix::fs::PermissionsExt;
        let script = home.path().join("fake-oversized-worker.sh");
        let body = "#!/usr/bin/env sh\nwhile IFS= read -r line; do\n  dd if=/dev/zero bs=1024 count=16600 2>/dev/null | tr '\\0' 'x'\n  printf '\\n'\ndone\n";
        fs::write(&script, body).expect("write oversized sh worker");
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
        SpeechWorkerLaunchSpec {
            program: script.to_string_lossy().into_owned(),
            args: Vec::new(),
        }
    };

    let client = LocalSpeechWorkerClient::with_launch_spec(
        home.path().to_path_buf(),
        Arc::clone(&ledger),
        spec,
    )
    .with_request_timeout(Duration::from_secs(15));

    let err = client
        .health()
        .await
        .expect_err("oversized worker line should fail cleanly");
    assert_eq!(err.code, "speech_worker_protocol_error");
    assert!(err.retryable);
    assert!(client.worker_pid().await.is_none());
    assert!(ledger.list().is_empty());
}

#[test]
fn model_manager_rejects_unconfigured_source_and_duplicate_concurrent_downloads() {
    use lyrel_daemon::speech::models::{LocalModelCatalogEntry, ModelDownloadSource};
    use std::sync::Barrier;

    // 1. Default UnconfiguredDownloadSource returns DownloadSourceUnavailable.
    let uncfg_home = TempDir::new().expect("temp home");
    let uncfg_mgr = LocalSpeechModelManager::new(uncfg_home.path());
    let err = uncfg_mgr
        .download("silero-vad")
        .expect_err("unconfigured source must return unavailable");
    assert!(matches!(
        err,
        SpeechModelError::DownloadSourceUnavailable(_)
    ));
    assert_eq!(err.code(), "model_download_unavailable");

    // 2. Concurrent download for the same model is rejected with DownloadInProgress.
    struct BlockingSource {
        entered: Arc<Barrier>,
        release: Arc<Barrier>,
    }

    impl ModelDownloadSource for BlockingSource {
        fn fetch(&self, _entry: &LocalModelCatalogEntry) -> Result<Vec<u8>, String> {
            self.entered.wait();
            self.release.wait();
            Ok(b"model-bytes".to_vec())
        }
    }

    let home = TempDir::new().expect("temp home");
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let mgr = Arc::new(LocalSpeechModelManager::with_source(
        home.path(),
        Arc::new(BlockingSource {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    ));

    let mgr_t1 = Arc::clone(&mgr);
    let t1 = std::thread::spawn(move || mgr_t1.download("silero-vad"));

    // Wait until t1 has marked silero-vad as Downloading and entered fetch().
    entered.wait();
    let dup_err = mgr
        .download("silero-vad")
        .expect_err("duplicate concurrent download must fail");
    assert!(matches!(dup_err, SpeechModelError::DownloadInProgress(_)));
    assert_eq!(dup_err.code(), "download_in_progress");

    // Release t1 and ensure it completes cleanly.
    release.wait();
    let ok = t1
        .join()
        .expect("join t1")
        .expect("first download succeeds");
    assert_eq!(
        ok.status,
        lyrel_protocol::session::voice_speech::LocalSpeechModelStatus::Ready
    );
}
