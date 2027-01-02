//! Subprocess black-box E2E tests for speech CLI commands:
//! `lyrel-daemon speech status [--home <path>] [--json]` and
//! `lyrel-daemon speech test-wav <file> [--home <path>] [--json] [--prompt <text>]`.
//!
//! Verifies strict exit codes (`0`, `1`, `2`, `4`), redacted config output (never leaking API
//! keys or raw PCM bytes), `--speech-worker` ledger cleanup after exit, WAV format validation,
//! honest local worker error reporting, and end-to-end transcription against a loopback OpenAI
//! mock server via `DictationStreamManager::transcribe_pcm_stream`.

use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::speech::audio::encode_pcm16_mono_wav;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const DAEMON_BIN: &str = env!("CARGO_BIN_EXE_lyrel-daemon");

fn run_daemon(args: &[&str], home: &Path) -> Output {
    Command::new(DAEMON_BIN)
        .args(args)
        .env("LYREL_HOME", home)
        .output()
        .expect("spawn lyrel-daemon")
}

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

fn encode_stereo_pcm16_wav(sample_rate: u32, frames: usize) -> Vec<u8> {
    let data_len = (frames * 4) as u32;
    let riff_size = 36 + data_len;
    let byte_rate = sample_rate * 4;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes()); // blockAlign
    out.extend_from_slice(&16u16.to_le_bytes()); // bitsPerSample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(44 + data_len as usize, 0);
    out
}

fn write_lyrel_config(home: &Path, config: &Value) {
    fs::create_dir_all(home).expect("create home dir");
    fs::write(
        home.join("lyrel.json"),
        serde_json::to_vec_pretty(config).expect("serialize config"),
    )
    .expect("write lyrel.json");
}

async fn spawn_mock_openai_transcription_server(
    expected_key: &'static str,
    transcript: &'static str,
) -> (
    SocketAddr,
    Arc<Mutex<Option<String>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock");
    let addr = listener.local_addr().expect("mock local_addr");
    let captured_body = Arc::new(Mutex::new(None));
    let body_slot = Arc::clone(&captured_body);

    let handle = tokio::spawn(async move {
        let Ok(Ok((mut stream, _))) =
            tokio::time::timeout(std::time::Duration::from_secs(10), listener.accept()).await
        else {
            return;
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
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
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
        let body_str = String::from_utf8_lossy(&buf[header_end + 4..]).into_owned();
        *body_slot.lock().unwrap() = Some(body_str);

        let expected_auth = format!(
            "authorization: bearer {}",
            expected_key.to_ascii_lowercase()
        );
        let auth_ok = headers
            .lines()
            .any(|line| line.to_ascii_lowercase().starts_with(&expected_auth));
        let is_transcription = headers
            .lines()
            .next()
            .is_some_and(|line| line.contains("/audio/transcriptions"));

        let (status, resp_body) = if !auth_ok {
            (
                "401 Unauthorized",
                format!(r#"{{"error":"unauthorized with {expected_key}"}}"#),
            )
        } else if is_transcription {
            (
                "200 OK",
                serde_json::to_string(&json!({ "text": transcript, "language": "en" })).unwrap(),
            )
        } else {
            ("404 Not Found", r#"{"error":"not found"}"#.to_owned())
        };

        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
            resp_body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.flush().await;
    });

    (addr, captured_body, handle)
}

#[test]
fn speech_cli_invalid_args_exit_2() {
    let home = TempDir::new().expect("temp home");

    let cases: Vec<Vec<&str>> = vec![
        vec!["speech"],
        vec!["speech", "unknown-cmd"],
        vec!["speech", "status", "--bogus"],
        vec!["speech", "status", "--home"],
        vec!["speech", "test-wav"],
        vec!["speech", "test-wav", "a.wav", "--unknown"],
        vec!["speech", "test-wav", "a.wav", "--prompt"],
        vec!["speech", "test-wav", "a.wav", "--home"],
        vec!["speech", "test-wav", "a.wav", "b.wav"],
    ];

    for args in cases {
        let out = run_daemon(&args, home.path());
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {args:?}, got {:?}, stdout={}, stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[test]
fn speech_status_human_and_json_redact_api_key_and_clean_ledger() {
    let home = TempDir::new().expect("temp home");
    let secret_key = "sk-super-secret-lyrel-diagnostic-key-98765";
    write_lyrel_config(
        home.path(),
        &json!({
            "speech": {
                "dictation": { "enabled": true, "provider": "local" },
                "voice": { "enabled": false, "turnDetection": "local", "stt": "local", "tts": "local" },
                "openai": {
                    "apiKey": secret_key,
                    "baseUrl": "http://127.0.0.1:9/v1"
                }
            }
        }),
    );

    // Human-readable output
    let human = run_daemon(
        &[
            "speech",
            "status",
            "--home",
            home.path().to_str().expect("utf8 path"),
        ],
        home.path(),
    );
    assert_eq!(
        human.status.code(),
        Some(0),
        "human status failed: stderr={}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    let human_stderr = String::from_utf8_lossy(&human.stderr);
    assert!(!human_stdout.contains(secret_key));
    assert!(!human_stderr.contains(secret_key));
    assert!(human_stdout.to_ascii_lowercase().contains("dictation"));
    assert!(human_stdout.to_ascii_lowercase().contains("voice"));
    assert!(human_stdout.contains("local"));
    assert!(human_stdout.contains("parakeet-stt"));
    assert!(human_stdout.contains("silero-vad"));

    // Ledger must be empty after status exits (no leaked worker helper record)
    let ledger = ManagedProcessLedger::system(home.path());
    assert!(
        ledger.list().is_empty(),
        "expected no leaked speech worker ledger entries after status, found {:?}",
        ledger.list()
    );

    // JSON output
    let json_out = run_daemon(
        &[
            "speech",
            "status",
            "--home",
            home.path().to_str().expect("utf8 path"),
            "--json",
        ],
        home.path(),
    );
    assert_eq!(
        json_out.status.code(),
        Some(0),
        "json status failed: stderr={}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let json_stdout = String::from_utf8_lossy(&json_out.stdout);
    let json_stderr = String::from_utf8_lossy(&json_out.stderr);
    assert!(!json_stdout.contains(secret_key));
    assert!(!json_stderr.contains(secret_key));

    let payload: Value = serde_json::from_str(&json_stdout).expect("valid JSON on stdout");
    assert_eq!(payload["dictation"]["enabled"], true);
    assert_eq!(payload["dictation"]["provider"], "local");
    assert_eq!(payload["voice"]["enabled"], false);
    assert_eq!(payload["voice"]["turnDetection"], "local");
    assert_eq!(payload["voice"]["stt"], "local");
    assert_eq!(payload["voice"]["tts"], "local");
    assert_eq!(payload["openai"]["apiKeyConfigured"], true);
    assert_eq!(payload["worker"]["healthy"], true);
    let models = payload["models"].as_array().expect("models array");
    assert!(models.iter().any(|m| m["id"] == "parakeet-stt"));
    assert!(models.iter().any(|m| m["id"] == "sherpa-tts"));
    assert!(models.iter().any(|m| m["id"] == "silero-vad"));
    assert!(ledger.list().is_empty());
}

#[test]
fn speech_test_wav_missing_file_exits_4() {
    let home = TempDir::new().expect("temp home");
    let missing = home.path().join("does-not-exist.wav");

    let out = run_daemon(
        &[
            "speech",
            "test-wav",
            missing.to_str().expect("utf8 path"),
            "--home",
            home.path().to_str().expect("utf8 path"),
        ],
        home.path(),
    );
    assert_eq!(out.status.code(), Some(4));

    let out_json = run_daemon(
        &[
            "speech",
            "test-wav",
            missing.to_str().expect("utf8 path"),
            "--home",
            home.path().to_str().expect("utf8 path"),
            "--json",
        ],
        home.path(),
    );
    assert_eq!(out_json.status.code(), Some(4));
    let payload: Value =
        serde_json::from_slice(&out_json.stdout).expect("valid JSON error on stdout");
    assert_eq!(payload["ok"], false);
}

#[test]
fn speech_test_wav_rejects_malformed_truncated_non_16k_and_stereo_with_exit_2() {
    let home = TempDir::new().expect("temp home");
    let home_str = home.path().to_str().expect("utf8 path");

    // 1. Malformed non-WAV bytes
    let garbage = home.path().join("garbage.wav");
    fs::write(&garbage, b"not a wav file at all").unwrap();
    let r1 = run_daemon(
        &[
            "speech",
            "test-wav",
            garbage.to_str().unwrap(),
            "--home",
            home_str,
        ],
        home.path(),
    );
    assert_eq!(r1.status.code(), Some(2), "garbage wav should exit 2");

    // 2. Truncated WAV header
    let valid_16k = encode_pcm16_mono_wav(16_000, &make_sine_pcm16le(16_000, 440.0, 200, 5000))
        .expect("encode 16k wav");
    let truncated = home.path().join("truncated.wav");
    fs::write(&truncated, &valid_16k[..24]).unwrap();
    let r2 = run_daemon(
        &[
            "speech",
            "test-wav",
            truncated.to_str().unwrap(),
            "--home",
            home_str,
        ],
        home.path(),
    );
    assert_eq!(r2.status.code(), Some(2), "truncated wav should exit 2");

    // 3. Valid WAV but 48 kHz instead of 16 kHz
    let wav_48k = encode_pcm16_mono_wav(48_000, &make_sine_pcm16le(48_000, 440.0, 200, 5000))
        .expect("encode 48k wav");
    let path_48k = home.path().join("rate48k.wav");
    fs::write(&path_48k, &wav_48k).unwrap();
    let r3 = run_daemon(
        &[
            "speech",
            "test-wav",
            path_48k.to_str().unwrap(),
            "--home",
            home_str,
            "--json",
        ],
        home.path(),
    );
    assert_eq!(r3.status.code(), Some(2), "48kHz wav should exit 2");
    let p3: Value = serde_json::from_slice(&r3.stdout).expect("json error for 48kHz");
    assert_eq!(p3["ok"], false);

    // 4. Stereo 16 kHz WAV
    let stereo = encode_stereo_pcm16_wav(16_000, 3200);
    let path_stereo = home.path().join("stereo.wav");
    fs::write(&path_stereo, &stereo).unwrap();
    let r4 = run_daemon(
        &[
            "speech",
            "test-wav",
            path_stereo.to_str().unwrap(),
            "--home",
            home_str,
        ],
        home.path(),
    );
    assert_eq!(r4.status.code(), Some(2), "stereo wav should exit 2");
}

#[test]
fn speech_test_wav_unconfigured_local_worker_exits_1_honestly_and_cleans_ledger() {
    let home = TempDir::new().expect("temp home");
    let home_str = home.path().to_str().expect("utf8 path");
    let wav = encode_pcm16_mono_wav(16_000, &make_sine_pcm16le(16_000, 440.0, 400, 6000))
        .expect("encode 16k wav");
    let wav_path = home.path().join("sample.wav");
    fs::write(&wav_path, &wav).unwrap();

    let out = run_daemon(
        &[
            "speech",
            "test-wav",
            wav_path.to_str().unwrap(),
            "--home",
            home_str,
            "--json",
        ],
        home.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected exit 1, stdout={}, stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).expect("valid JSON error");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["error"]["code"], "model_not_downloaded");
    assert_eq!(payload["provider"], "local");

    let ledger = ManagedProcessLedger::system(home.path());
    assert!(
        ledger.list().is_empty(),
        "expected no leaked worker ledger entry after failed test-wav"
    );
}

#[tokio::test]
async fn speech_test_wav_openai_loopback_mock_exits_0_in_human_and_json_modes() {
    let secret_key = "sk-cli-loopback-test-key-secret";
    let expected_transcript = "diagnostic dictation succeeded";
    let wav = encode_pcm16_mono_wav(16_000, &make_sine_pcm16le(16_000, 440.0, 500, 7000))
        .expect("encode 16k wav");

    // 1. JSON mode with --prompt
    let home = TempDir::new().expect("temp home");
    let wav_path = home.path().join("ok.wav");
    fs::write(&wav_path, &wav).unwrap();

    let (addr, captured, server) =
        spawn_mock_openai_transcription_server(secret_key, expected_transcript).await;
    write_lyrel_config(
        home.path(),
        &json!({
            "speech": {
                "dictation": { "enabled": true, "provider": "openai" },
                "openai": {
                    "baseUrl": format!("http://{addr}/v1"),
                    "apiKey": secret_key,
                    "sttModel": "whisper-1"
                }
            }
        }),
    );

    let home_path = home.path().to_path_buf();
    let wav_path_clone = wav_path.clone();
    let json_out = tokio::task::spawn_blocking(move || {
        run_daemon(
            &[
                "speech",
                "test-wav",
                wav_path_clone.to_str().unwrap(),
                "--home",
                home_path.to_str().unwrap(),
                "--prompt",
                "LyrelSpeechCli",
                "--json",
            ],
            &home_path,
        )
    })
    .await
    .expect("join blocking cli");
    server.await.expect("mock server task");

    assert_eq!(
        json_out.status.code(),
        Some(0),
        "stdout={}, stderr={}",
        String::from_utf8_lossy(&json_out.stdout),
        String::from_utf8_lossy(&json_out.stderr)
    );
    let stdout_str = String::from_utf8_lossy(&json_out.stdout);
    let stderr_str = String::from_utf8_lossy(&json_out.stderr);
    assert!(!stdout_str.contains(secret_key));
    assert!(!stderr_str.contains(secret_key));

    let payload: Value = serde_json::from_str(&stdout_str).expect("valid json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["provider"], "openai");
    assert_eq!(payload["text"], expected_transcript);
    assert_eq!(payload["durationMs"], 500);
    assert!(payload["elapsedMs"].as_u64().is_some());
    assert!(payload["ackSeq"].as_i64().is_some_and(|v| v >= 0));
    assert!(
        payload["finishTimeoutMs"]
            .as_u64()
            .is_some_and(|v| v >= 10_000)
    );

    let body = captured
        .lock()
        .unwrap()
        .clone()
        .expect("server captured request body");
    assert!(body.contains("LyrelSpeechCli"), "prompt must be forwarded");

    // 2. Human-readable mode
    let (addr2, _captured2, server2) =
        spawn_mock_openai_transcription_server(secret_key, expected_transcript).await;
    write_lyrel_config(
        home.path(),
        &json!({
            "speech": {
                "dictation": { "enabled": true, "provider": "openai" },
                "openai": {
                    "baseUrl": format!("http://{addr2}/v1"),
                    "apiKey": secret_key,
                    "sttModel": "whisper-1"
                }
            }
        }),
    );

    let home_path2 = home.path().to_path_buf();
    let human_out = tokio::task::spawn_blocking(move || {
        run_daemon(
            &[
                "speech",
                "test-wav",
                wav_path.to_str().unwrap(),
                "--home",
                home_path2.to_str().unwrap(),
            ],
            &home_path2,
        )
    })
    .await
    .expect("join blocking cli");
    server2.await.expect("mock server task 2");

    assert_eq!(
        human_out.status.code(),
        Some(0),
        "stdout={}, stderr={}",
        String::from_utf8_lossy(&human_out.stdout),
        String::from_utf8_lossy(&human_out.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&human_out.stdout);
    let human_stderr = String::from_utf8_lossy(&human_out.stderr);
    assert!(!human_stdout.contains(secret_key));
    assert!(!human_stderr.contains(secret_key));
    assert!(human_stdout.contains(expected_transcript));
    assert!(human_stdout.to_ascii_lowercase().contains("duration"));
    assert!(human_stdout.to_ascii_lowercase().contains("elapsed"));
}

#[test]
fn speech_test_wav_missing_openai_key_and_unlinked_sherpa_runtime_exit_1() {
    let wav = encode_pcm16_mono_wav(16_000, &make_sine_pcm16le(16_000, 440.0, 300, 6000))
        .expect("encode 16k wav");

    // 1. OpenAI provider configured without an API key -> exit 1, missing_api_key
    let home_openai = TempDir::new().expect("temp home openai");
    let wav_openai = home_openai.path().join("sample.wav");
    fs::write(&wav_openai, &wav).unwrap();
    write_lyrel_config(
        home_openai.path(),
        &json!({
            "speech": {
                "dictation": { "enabled": true, "provider": "openai" },
                "openai": {
                    "baseUrl": "https://api.openai.com/v1"
                }
            }
        }),
    );

    let out_openai = run_daemon(
        &[
            "speech",
            "test-wav",
            wav_openai.to_str().unwrap(),
            "--home",
            home_openai.path().to_str().unwrap(),
            "--json",
        ],
        home_openai.path(),
    );
    assert_eq!(out_openai.status.code(), Some(1));
    let p_openai: Value = serde_json::from_slice(&out_openai.stdout).expect("json error");
    assert_eq!(p_openai["ok"], false);
    assert_eq!(p_openai["provider"], "openai");
    assert_eq!(p_openai["error"]["code"], "missing_api_key");

    // 2. Local provider with placeholder model file present -> exit 1, sherpa_runtime_unavailable
    let home_local = TempDir::new().expect("temp home local");
    let wav_local = home_local.path().join("sample.wav");
    fs::write(&wav_local, &wav).unwrap();
    let models_dir = home_local.path().join("speech").join("models");
    fs::create_dir_all(&models_dir).unwrap();
    fs::write(models_dir.join("parakeet-stt.onnx"), b"stub-model").unwrap();

    let out_local = run_daemon(
        &[
            "speech",
            "test-wav",
            wav_local.to_str().unwrap(),
            "--home",
            home_local.path().to_str().unwrap(),
            "--json",
        ],
        home_local.path(),
    );
    assert_eq!(out_local.status.code(), Some(1));
    let p_local: Value = serde_json::from_slice(&out_local.stdout).expect("json error");
    assert_eq!(p_local["ok"], false);
    assert_eq!(p_local["provider"], "local");
    assert_eq!(p_local["error"]["code"], "sherpa_runtime_unavailable");

    let ledger = ManagedProcessLedger::system(home_local.path());
    assert!(
        ledger.list().is_empty(),
        "expected no leaked worker ledger entry after sherpa_runtime_unavailable"
    );
}
