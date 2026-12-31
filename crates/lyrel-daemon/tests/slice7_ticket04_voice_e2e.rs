//! Black-box integration tests for Slice 7 Ticket 04:
//! Realtime Voice session lifecycle, `set_voice_mode` guardrails (`voice_mode_disabled`,
//! `missing_local_models`), full turn flow (`listening -> thinking -> speaking -> listening`),
//! bidirectional **Agent session** Timeline sync, VAD `speech_started` **Barge-in**,
//! `abort_request` cancellation, `WorkspaceWrite` RBAC + disconnect cleanup,
//! internal `ToolPolicy` gating for `speak`, and external `/mcp` hard exclusion of
//! `speak`, `voice_speak`, `voice_stop`, and all `ToolGroup::Voice` tools.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_manager::CreateAgentInput;
use lyrel_daemon::agent_timeline::{TimelineFetchOptions, TimelineScope};
use lyrel_daemon::agent_types::{ToolPolicy, UnmatchedToolPolicy};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::proxy::ProxyConfig;
use lyrel_daemon::speech::SpeechService;
use lyrel_daemon::speech::audio::DEFAULT_SAMPLE_RATE_HZ;
use lyrel_daemon::speech::local_worker::{LocalSpeechWorkerClient, SpeechWorkerLaunchSpec};
use lyrel_daemon::speech::models::{LocalFixtureDownloadSource, LocalSpeechModelManager};
use lyrel_daemon::tool_catalog::{AgentMcpBinding, ToolCallError, ToolFilter, ToolGroup};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// First-sample sentinels interpreted deterministically by our Fake Speech/VAD Worker.
const VAD_SENTINEL_SILENCE: i16 = 0x0000;
const VAD_SENTINEL_VOICE_ACTIVE: i16 = 0x1111;
const VAD_SENTINEL_SPEECH_STOPPED: i16 = 0x2222;
const VAD_SENTINEL_SPEECH_STARTED: i16 = 0x7777;

fn make_pcm_chunk(sentinel: i16, samples: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let s = if i == 0 { sentinel } else { 400 };
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn create_fake_voice_worker_script(dir: &Path) -> SpeechWorkerLaunchSpec {
    #[cfg(windows)]
    {
        let script = dir.join("fake-voice-worker.ps1");
        let body = r#"$ErrorActionPreference = 'Stop'
$reader = [Console]::In
while ($null -ne ($line = $reader.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $req = $line | ConvertFrom-Json
    switch ($req.type) {
        'health' {
            $resp = @{ status = 'ok'; id = $req.id; result = @{ backend = 'fake-voice'; pid = $PID } } | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }
        'stt' {
            $resp = @{ status = 'ok'; id = $req.id; result = @{ text = 'hello voice agent'; language = 'en' } } | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }
        'tts' {
            # Return 12800 bytes (6400 samples = 400ms @ 16kHz -> multiple audio_output chunks)
            $bytes = New-Object byte[] 12800
            for ($i = 0; $i -lt $bytes.Length; $i += 2) {
                $bytes[$i] = 0x20
                $bytes[$i + 1] = 0x00
            }
            $b64 = [Convert]::ToBase64String($bytes)
            $resp = @{ status = 'ok'; id = $req.id; result = @{ audio_b64 = $b64; sample_rate = 16000; format = 'audio/pcm;rate=16000;bits=16' } } | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }
        'vad_step' {
            $raw = [Convert]::FromBase64String($req.audio_b64)
            $first = 0
            if ($raw.Length -ge 2) {
                $first = [BitConverter]::ToInt16($raw, 0)
            }
            $evt = 'voice_active'
            $isSpeech = $true
            $prob = 0.85
            if ($first -eq 0x7777) {
                $evt = 'speech_started'
                $isSpeech = $true
                $prob = 0.99
            } elseif ($first -eq 0x2222) {
                $evt = 'speech_stopped'
                $isSpeech = $false
                $prob = 0.05
            } elseif ($first -eq 0x0000) {
                $evt = 'silence'
                $isSpeech = $false
                $prob = 0.01
            }
            $resp = @{ status = 'ok'; id = $req.id; result = @{ probability = $prob; is_speech = $isSpeech; event = $evt } } | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }
        'shutdown' {
            $resp = @{ status = 'ok'; id = $req.id; result = @{ ok = $true } } | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
            break
        }
    }
}
"#;
        fs::write(&script, body).expect("write fake voice worker ps1");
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
        use std::sync::OnceLock;
        static BIN_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        let bytes = BIN_BYTES.get_or_init(|| {
            let build_dir = TempDir::new().expect("create temp dir for fake voice worker build");
            let src = build_dir.path().join("fake_voice_worker.rs");
            let bin = build_dir.path().join("fake-voice-worker");
            let worker_src = r##"
use std::io::{self, BufRead, Write};

fn extract_str<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":\"");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_first_two_bytes(b64_prefix: &str) -> Option<(u8, u8)> {
    let bytes = b64_prefix.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let v0 = b64_val(bytes[0])?;
    let v1 = b64_val(bytes[1])?;
    let v2 = b64_val(bytes[2])?;
    let b0 = (v0 << 2) | (v1 >> 4);
    let b1 = ((v1 & 0x0f) << 4) | (v2 >> 2);
    Some((b0, b1))
}

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let tts_b64 = format!("{}=", "A".repeat(17067));
    let mut line = String::new();
    let mut reader = stdin.lock();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let id = extract_str(&line, "id").unwrap_or("");
        let kind = extract_str(&line, "type").unwrap_or("");
        match kind {
            "health" => {
                let _ = writeln!(
                    out,
                    "{{\"status\":\"ok\",\"id\":\"{id}\",\"result\":{{\"backend\":\"fake-voice\",\"pid\":{}}}}}",
                    std::process::id()
                );
            }
            "stt" => {
                let _ = writeln!(
                    out,
                    "{{\"status\":\"ok\",\"id\":\"{id}\",\"result\":{{\"text\":\"hello voice agent\",\"language\":\"en\"}}}}"
                );
            }
            "tts" => {
                let _ = writeln!(
                    out,
                    "{{\"status\":\"ok\",\"id\":\"{id}\",\"result\":{{\"audio_b64\":\"{tts_b64}\",\"sample_rate\":16000,\"format\":\"audio/pcm;rate=16000;bits=16\"}}}}"
                );
            }
            "vad_step" => {
                let prefix = line
                    .find("\"audio_b64\":\"")
                    .map(|idx| {
                        let start = idx + "\"audio_b64\":\"".len();
                        let end = line.len().min(start + 4);
                        &line[start..end]
                    })
                    .unwrap_or("");
                let (prob, is_speech, evt) = match decode_first_two_bytes(prefix) {
                    Some((0x77, 0x77)) => ("0.99", "true", "speech_started"),
                    Some((0x22, 0x22)) => ("0.05", "false", "speech_stopped"),
                    Some((0x00, 0x00)) => ("0.01", "false", "silence"),
                    _ => ("0.85", "true", "voice_active"),
                };
                let _ = writeln!(
                    out,
                    "{{\"status\":\"ok\",\"id\":\"{id}\",\"result\":{{\"probability\":{prob},\"is_speech\":{is_speech},\"event\":\"{evt}\"}}}}"
                );
            }
            "shutdown" => {
                let _ = writeln!(
                    out,
                    "{{\"status\":\"ok\",\"id\":\"{id}\",\"result\":{{\"ok\":true}}}}"
                );
                let _ = out.flush();
                break;
            }
            _ => {}
        }
        let _ = out.flush();
    }
}
"##;
            fs::write(&src, worker_src).expect("write fake_voice_worker.rs");
            let status = std::process::Command::new("rustc")
                .arg("-O")
                .arg(&src)
                .arg("-o")
                .arg(&bin)
                .status()
                .expect("rustc must compile fake_voice_worker");
            assert!(status.success(), "rustc failed compiling fake_voice_worker");
            fs::read(&bin).expect("read compiled fake-voice-worker")
        });
        let bin_path = dir.join("fake-voice-worker");
        fs::write(&bin_path, bytes).expect("write fake-voice-worker binary");
        let mut perms = fs::metadata(&bin_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin_path, perms).unwrap();
        SpeechWorkerLaunchSpec {
            program: bin_path.to_string_lossy().into_owned(),
            args: Vec::new(),
        }
    }
}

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
        fs::write(fixtures.path().join("silero_vad.onnx"), b"fake-vad").unwrap();
        fs::write(fixtures.path().join("parakeet-stt.onnx"), b"fake-stt").unwrap();
        fs::write(fixtures.path().join("sherpa-tts.onnx"), b"fake-tts").unwrap();

        let home_path: PathBuf = home.path().to_path_buf();
        let db = Arc::new(DaemonDatabase::open(&home_path.join("lyrel.db")).expect("open db"));
        let keypair = DaemonKeyPair::load_or_generate(&home_path).expect("keypair");
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home_path.clone(),
            "srv_voice_test".to_owned(),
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
        let fake_spec = create_fake_voice_worker_script(fixtures.path());
        let fake_worker = Arc::new(
            LocalSpeechWorkerClient::with_launch_spec(
                home_path.clone(),
                Arc::clone(&base_state.managed_processes),
                fake_spec,
            )
            .with_request_timeout(Duration::from_secs(10)),
        );
        let custom_speech = Arc::new(
            SpeechService::new(
                home_path,
                Arc::clone(&base_state.daemon_config),
                Arc::clone(&base_state.managed_processes),
                ProxyConfig::default(),
            )
            .with_models(fixture_models)
            .with_local_worker(fake_worker),
        );
        let state = Arc::new(base_state.with_speech(custom_speech));
        let server = DaemonHttpServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            Arc::clone(&state),
            HttpServerConfig {
                server_id: "srv_voice_test".to_owned(),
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

    fn enable_voice_mode_and_download_models(&self) {
        self.state
            .speech
            .models
            .download("silero-vad")
            .expect("download silero-vad");
        self.state
            .speech
            .models
            .download("parakeet-stt")
            .expect("download parakeet-stt");
        self.state
            .speech
            .models
            .download("sherpa-tts")
            .expect("download sherpa-tts");
        self.enable_voice_mode_only();
    }

    fn enable_voice_mode_only(&self) {
        self.state
            .speech
            .config
            .apply_patch(&json!({
                "speech": {
                    "voice": {
                        "enabled": true,
                        "turnDetection": "local",
                        "stt": "local",
                        "tts": "local"
                    }
                }
            }))
            .expect("enable voice mode");
    }

    async fn create_target_agent(&self) -> String {
        let agent = self
            .state
            .agents
            .create_agent(CreateAgentInput {
                id: None,
                provider: "mock".to_owned(),
                cwd: self._home.path().to_string_lossy().into_owned(),
                workspace_id: None,
                title: Some("Voice Sync Target".to_owned()),
                model: None,
                mode: None,
                thinking: None,
                provider_options: Default::default(),
                tool_policy: ToolPolicy::default(),
                background: false,
                internal: false,
                parent_agent_id: None,
            })
            .await
            .expect("create target agent");
        agent.id
    }

    async fn shutdown(self) {
        self.server.shutdown().await;
    }
}

async fn open_ws_owner(addr: SocketAddr, client_id: &str) -> WsStream {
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
            return ws;
        }
    }
}

async fn open_ws_with_device(
    addr: SocketAddr,
    client_id: &str,
    seed: &[u8; 32],
    invite: &str,
) -> WsStream {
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
            return ws;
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
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Some(Ok(Message::Text(txt))) = ws.next().await else {
                panic!("WS closed before expected message");
            };
            let env: Value = serde_json::from_str(&txt).unwrap();
            if env["type"] == "session" && pred(&env["message"]) {
                return env["message"].clone();
            }
        }
    })
    .await
    .expect("timed out waiting for expected WS message")
}

async fn raw_http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect http");
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut resp_bytes = Vec::new();
    stream.read_to_end(&mut resp_bytes).await.unwrap();
    let resp_str = String::from_utf8_lossy(&resp_bytes);
    let (head, body_part) = resp_str.split_once("\r\n\r\n").unwrap_or((&resp_str, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, body_part.to_owned())
}

#[tokio::test]
async fn set_voice_mode_rejected_when_disabled_or_models_missing() {
    let daemon = TestDaemon::start().await;
    let mut ws = open_ws_owner(daemon.addr, "voice-guard-owner").await;

    // 1. Default policy: voice mode is disabled.
    send_session(
        &mut ws,
        json!({
            "type": "set_voice_mode",
            "enabled": true,
            "requestId": "req-disabled"
        }),
    )
    .await;
    let resp = recv_session_matching(&mut ws, |m| {
        m["type"] == "set_voice_mode_response" && m["payload"]["requestId"] == "req-disabled"
    })
    .await;
    assert_eq!(resp["payload"]["enabled"], false);
    assert_eq!(resp["payload"]["errorCode"], "voice_mode_disabled");
    assert!(resp["payload"]["error"].as_str().is_some());

    // 2. Enable voice mode without downloading required local models.
    daemon.enable_voice_mode_only();
    send_session(
        &mut ws,
        json!({
            "type": "set_voice_mode",
            "enabled": true,
            "requestId": "req-missing"
        }),
    )
    .await;
    let resp = recv_session_matching(&mut ws, |m| {
        m["type"] == "set_voice_mode_response" && m["payload"]["requestId"] == "req-missing"
    })
    .await;
    assert_eq!(resp["payload"]["enabled"], false);
    assert_eq!(resp["payload"]["errorCode"], "missing_local_models");
    let err_msg = resp["payload"]["error"].as_str().unwrap_or("");
    assert!(err_msg.contains("silero-vad"));
    assert!(err_msg.contains("parakeet-stt"));
    assert!(err_msg.contains("sherpa-tts"));

    daemon.shutdown().await;
}

#[tokio::test]
async fn full_voice_turn_flow_and_bidirectional_timeline_sync() {
    let daemon = TestDaemon::start().await;
    daemon.enable_voice_mode_and_download_models();
    let agent_id = daemon.create_target_agent().await;

    let mut ws = open_ws_owner(daemon.addr, "voice-turn-owner").await;

    send_session(
        &mut ws,
        json!({
            "type": "set_voice_mode",
            "enabled": true,
            "agentId": agent_id,
            "requestId": "req-enable"
        }),
    )
    .await;

    let enable_resp = recv_session_matching(&mut ws, |m| {
        m["type"] == "set_voice_mode_response" && m["payload"]["requestId"] == "req-enable"
    })
    .await;
    assert_eq!(enable_resp["payload"]["enabled"], true);
    assert_eq!(enable_resp["payload"]["agentId"], agent_id);

    let listening = recv_session_matching(&mut ws, |m| {
        m["type"] == "voice_input_state" && m["payload"]["state"] == "listening"
    })
    .await;
    assert_eq!(listening["payload"]["agentId"], agent_id);

    // Send 48 kHz PCM16LE mono chunk with isLast=true (tests resampling to 16 kHz too).
    let pcm_48k = make_pcm_chunk(VAD_SENTINEL_VOICE_ACTIVE, 960);
    send_session(
        &mut ws,
        json!({
            "type": "voice_audio_chunk",
            "audio": STANDARD.encode(&pcm_48k),
            "format": "audio/pcm;rate=48000;bits=16",
            "isLast": true
        }),
    )
    .await;

    let mut saw_thinking = false;
    let mut saw_speaking = false;
    let mut transcript: Option<String> = None;
    let mut assistant_text: Option<String> = None;
    let mut audio_ids: Vec<String> = Vec::new();
    let mut saw_last_audio = false;

    tokio::time::timeout(Duration::from_secs(10), async {
        while !(saw_thinking
            && saw_speaking
            && transcript.is_some()
            && assistant_text.is_some()
            && saw_last_audio)
        {
            let Some(Ok(Message::Text(txt))) = ws.next().await else {
                panic!("WS closed mid-turn");
            };
            let env: Value = serde_json::from_str(&txt).unwrap();
            if env["type"] != "session" {
                continue;
            }
            let msg = &env["message"];
            match msg["type"].as_str() {
                Some("voice_input_state") => match msg["payload"]["state"].as_str() {
                    Some("thinking") => saw_thinking = true,
                    Some("speaking") => saw_speaking = true,
                    _ => {}
                },
                Some("transcription_result") => {
                    assert_eq!(msg["payload"]["agentId"], agent_id);
                    assert_eq!(msg["payload"]["isFinal"], true);
                    transcript = msg["payload"]["text"].as_str().map(ToOwned::to_owned);
                }
                Some("assistant_chunk") => {
                    assert_eq!(msg["payload"]["agentId"], agent_id);
                    assistant_text = msg["payload"]["text"].as_str().map(ToOwned::to_owned);
                }
                Some("audio_output") => {
                    assert_eq!(msg["payload"]["format"], "audio/pcm;rate=16000;bits=16");
                    let id = msg["payload"]["id"].as_str().unwrap().to_owned();
                    audio_ids.push(id);
                    if msg["payload"]["isLast"] == true {
                        saw_last_audio = true;
                    }
                }
                _ => {}
            }
        }
    })
    .await
    .expect("timed out waiting for full voice turn events");

    assert_eq!(transcript.as_deref(), Some("hello voice agent"));
    assert!(assistant_text.as_deref().is_some_and(|t| !t.is_empty()));
    assert!(
        audio_ids.len() >= 2,
        "expected multi-chunk TTS audio output, got {}",
        audio_ids.len()
    );

    // Acknowledge all audio chunks -> daemon returns to listening.
    for id in audio_ids {
        send_session(&mut ws, json!({ "type": "audio_played", "id": id })).await;
    }
    let back_to_listening = recv_session_matching(&mut ws, |m| {
        m["type"] == "voice_input_state" && m["payload"]["state"] == "listening"
    })
    .await;
    assert_eq!(back_to_listening["payload"]["agentId"], agent_id);

    // Verify bidirectional Agent session Timeline sync (user transcript + assistant reply).
    let page = daemon
        .state
        .agents
        .timeline()
        .fetch_page(
            &TimelineScope::root(&agent_id),
            &TimelineFetchOptions::default(),
        )
        .expect("fetch timeline");
    let has_user = page.rows.iter().any(|r| {
        r.item["type"] == "user_message"
            && r.item["text"] == "hello voice agent"
            && r.item["source"] == "voice"
    });
    let has_assistant = page.rows.iter().any(|r| {
        r.item["type"] == "assistant_message"
            && r.item["text"] == assistant_text.as_deref().unwrap_or("")
            && r.item["source"] == "voice"
    });
    assert!(
        has_user,
        "expected user voice transcript in target agent timeline: {:?}",
        page.rows
    );
    assert!(
        has_assistant,
        "expected assistant voice reply in target agent timeline: {:?}",
        page.rows
    );

    daemon.shutdown().await;
}

#[tokio::test]
async fn vad_speech_started_barge_in_and_abort_request_cancel_active_tts() {
    let daemon = TestDaemon::start().await;
    daemon.enable_voice_mode_and_download_models();
    let agent_id = daemon.create_target_agent().await;

    let mut ws = open_ws_owner(daemon.addr, "voice-barge-in-owner").await;
    send_session(
        &mut ws,
        json!({
            "type": "set_voice_mode",
            "enabled": true,
            "agentId": agent_id,
            "requestId": "req-barge"
        }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| {
        m["type"] == "voice_input_state" && m["payload"]["state"] == "listening"
    })
    .await;

    // Trigger turn 1 via VAD speech_stopped after buffering speech.
    let active_pcm = make_pcm_chunk(VAD_SENTINEL_VOICE_ACTIVE, 320);
    send_session(
        &mut ws,
        json!({
            "type": "voice_audio_chunk",
            "audio": STANDARD.encode(&active_pcm),
            "format": "audio/pcm;rate=16000;bits=16",
            "isLast": false
        }),
    )
    .await;
    let stop_pcm = make_pcm_chunk(VAD_SENTINEL_SPEECH_STOPPED, 320);
    send_session(
        &mut ws,
        json!({
            "type": "voice_audio_chunk",
            "audio": STANDARD.encode(&stop_pcm),
            "format": "audio/pcm;rate=16000;bits=16",
            "isLast": false
        }),
    )
    .await;

    // Wait until Speaking + first audio_output arrives (don't ack yet!).
    let first_audio = recv_session_matching(&mut ws, |m| m["type"] == "audio_output").await;
    let stale_id = first_audio["payload"]["id"].as_str().unwrap().to_owned();

    // Send VAD speech_started sentinel -> triggers immediate Barge-in!
    let barge_pcm = make_pcm_chunk(VAD_SENTINEL_SPEECH_STARTED, 320);
    send_session(
        &mut ws,
        json!({
            "type": "voice_audio_chunk",
            "audio": STANDARD.encode(&barge_pcm),
            "format": "audio/pcm;rate=16000;bits=16",
            "isLast": false
        }),
    )
    .await;
    let interrupted = recv_session_matching(&mut ws, |m| {
        m["type"] == "voice_input_state" && m["payload"]["state"] == "interrupted"
    })
    .await;
    assert_eq!(interrupted["payload"]["reason"], "barge_in");

    // Stale audio_played for cancelled utterance must be ignored safely.
    send_session(&mut ws, json!({ "type": "audio_played", "id": stale_id })).await;

    // Trigger turn 2 and cancel via explicit abort_request.
    let silence_pcm = make_pcm_chunk(VAD_SENTINEL_SILENCE, 320);
    send_session(
        &mut ws,
        json!({
            "type": "voice_audio_chunk",
            "audio": STANDARD.encode(&silence_pcm),
            "format": "audio/pcm;rate=16000;bits=16",
            "isLast": true
        }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| {
        m["type"] == "voice_input_state" && m["payload"]["state"] == "speaking"
    })
    .await;

    send_session(&mut ws, json!({ "type": "abort_request" })).await;
    let aborted = recv_session_matching(&mut ws, |m| {
        m["type"] == "voice_input_state" && m["payload"]["state"] == "interrupted"
    })
    .await;
    assert_eq!(aborted["payload"]["reason"], "abort_request");

    daemon.shutdown().await;
}

#[tokio::test]
async fn workspace_write_authz_and_disconnect_cleanup() {
    let daemon = TestDaemon::start().await;
    daemon.enable_voice_mode_and_download_models();

    // Create a read-only (Viewer) invited device (no WorkspaceWrite).
    let mut setup_owner = open_ws_owner(daemon.addr, "voice-invite-owner").await;
    send_session(
        &mut setup_owner,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "inv-ro-voice",
            "targetKind": "new_account",
            "targetLabel": "Viewer Voice",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    let inv_resp = recv_session_matching(&mut setup_owner, |m| {
        m["type"] == "access.invitation.create.response"
            && m["payload"]["requestId"] == "inv-ro-voice"
    })
    .await;
    let inv_token = inv_resp["payload"]["token"].as_str().unwrap().to_owned();
    let _ = setup_owner.close(None).await;

    let seed = [42u8; 32];
    let mut ro_ws = open_ws_with_device(daemon.addr, "voice-ro", &seed, &inv_token).await;

    for msg in [
        json!({ "type": "set_voice_mode", "enabled": true, "requestId": "ro-1" }),
        json!({ "type": "voice_audio_chunk", "audio": STANDARD.encode([0u8; 32]), "format": "audio/pcm;rate=16000;bits=16", "isLast": false }),
        json!({ "type": "audio_played", "id": "aud_1" }),
        json!({ "type": "abort_request" }),
    ] {
        send_session(&mut ro_ws, msg).await;
        let err = recv_session_matching(&mut ro_ws, |m| m["type"] == "rpc_error").await;
        assert_eq!(err["payload"]["code"], "permission_denied");
    }

    // Owner enables voice mode without specifying agentId -> creates hidden voice background agent.
    let mut owner_ws = open_ws_owner(daemon.addr, "voice-cleanup-owner").await;
    send_session(
        &mut owner_ws,
        json!({ "type": "set_voice_mode", "enabled": true, "requestId": "own-on" }),
    )
    .await;
    let enabled = recv_session_matching(&mut owner_ws, |m| {
        m["type"] == "set_voice_mode_response" && m["payload"]["requestId"] == "own-on"
    })
    .await;
    assert_eq!(enabled["payload"]["enabled"], true);
    let bg_id = enabled["payload"]["agentId"].as_str().unwrap().to_owned();
    let bg_agent = daemon
        .state
        .agents
        .get_agent(&bg_id)
        .unwrap()
        .expect("hidden voice background agent created");
    assert!(bg_agent.background);
    assert!(bg_agent.internal);
    assert_eq!(bg_agent.tool_policy.unmatched, UnmatchedToolPolicy::Deny);
    assert!(bg_agent.tool_policy.deny_message.is_some());
    assert_eq!(daemon.state.speech.voice.active_session_count(), 1);

    // Disconnecting the socket cleans up the active voice session automatically.
    let _ = owner_ws.close(None).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.state.speech.voice.active_session_count() > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("voice session should be cleaned up on WS disconnect");

    daemon.shutdown().await;
}

#[tokio::test]
async fn external_mcp_hard_excludes_voice_tools_and_internal_tool_policy_gates_speak() {
    let daemon = TestDaemon::start().await;

    // Grant ALL permissions to external /mcp caller with bearer=false, oauth=false.
    let all_perms = vec![
        DaemonPermission::WorkspaceRead,
        DaemonPermission::WorkspaceWrite,
        DaemonPermission::DaemonRead,
        DaemonPermission::DaemonManage,
        DaemonPermission::AutomationManage,
        DaemonPermission::AccessManage,
    ];
    let mut ws = open_ws_owner(daemon.addr, "mcp-voice-owner").await;
    send_session(
        &mut ws,
        json!({
            "type": "mcp_server.configure.request",
            "requestId": "cfg-mcp-all",
            "enabled": true,
            "auth": {
                "bearerTokens": false,
                "oauth": false,
                "defaultPermissions": all_perms
            }
        }),
    )
    .await;
    let cfg_resp = recv_session_matching(&mut ws, |m| {
        m["type"] == "mcp_server.configure.response" && m["payload"]["requestId"] == "cfg-mcp-all"
    })
    .await;
    assert!(cfg_resp["payload"].get("error").is_none());

    // 1. External /mcp tools/list must NEVER contain speak, voice_speak, voice_stop, or any ToolGroup::Voice tool.
    let (status, list_body) = raw_http_request(
        daemon.addr,
        "POST",
        "/mcp",
        &[("Content-Type", "application/json")],
        br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .await;
    assert_eq!(status, 200);
    let list_json: Value = serde_json::from_str(&list_body).unwrap();
    let listed_names: HashSet<String> = list_json["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str().map(ToOwned::to_owned))
        .collect();

    let voice_tools: Vec<String> = daemon
        .state
        .tool_catalog
        .all()
        .iter()
        .filter(|t| t.group == ToolGroup::Voice)
        .map(|t| t.name.clone())
        .collect();
    assert!(voice_tools.contains(&"speak".to_owned()));
    assert!(voice_tools.contains(&"voice_speak".to_owned()));
    assert!(voice_tools.contains(&"voice_stop".to_owned()));

    for name in &voice_tools {
        assert!(
            !listed_names.contains(name),
            "external /mcp tools/list must NEVER expose voice tool '{name}'"
        );
        // 2. External /mcp tools/call must REJECT every voice tool even with ALL permissions granted.
        let call_payload = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": { "text": "unauthorized" }
            }
        }))
        .unwrap();
        let (call_status, call_body) = raw_http_request(
            daemon.addr,
            "POST",
            "/mcp",
            &[("Content-Type", "application/json")],
            &call_payload,
        )
        .await;
        assert_eq!(call_status, 200);
        let call_json: Value = serde_json::from_str(&call_body).unwrap();
        assert!(
            call_json.get("error").is_some(),
            "external /mcp tools/call must reject voice tool '{name}': {call_json}"
        );
    }

    // 3. Internal voice background agent `speak` tool is gated strictly by centralized ToolPolicy.
    let internal_voice_filter = ToolFilter {
        paseo_tools: true,
        internal: true,
        allowed_groups: Some([ToolGroup::Voice].into_iter().collect()),
    };

    let allow_binding = AgentMcpBinding {
        agent_id: "agt_voice_allow".to_owned(),
        filter: internal_voice_filter.clone(),
        tool_policy: ToolPolicy {
            preapproved: vec!["speak".to_owned()],
            unmatched: UnmatchedToolPolicy::Ask,
            deny_message: None,
        },
    };
    assert!(
        daemon
            .state
            .tool_catalog
            .invoke(&allow_binding, "speak", json!({ "text": "hello" }))
            .is_ok(),
        "speak must succeed when preapproved by ToolPolicy"
    );

    let ask_binding = AgentMcpBinding {
        agent_id: "agt_voice_ask".to_owned(),
        filter: internal_voice_filter.clone(),
        tool_policy: ToolPolicy {
            preapproved: vec![],
            unmatched: UnmatchedToolPolicy::Ask,
            deny_message: None,
        },
    };
    assert_eq!(
        daemon
            .state
            .tool_catalog
            .invoke(&ask_binding, "speak", json!({ "text": "hello" })),
        Err(ToolCallError::ApprovalRequired {
            tool: "speak".to_owned()
        })
    );

    let deny_binding = AgentMcpBinding {
        agent_id: "agt_voice_deny".to_owned(),
        filter: internal_voice_filter,
        tool_policy: ToolPolicy {
            preapproved: vec![],
            unmatched: UnmatchedToolPolicy::Deny,
            deny_message: Some("voice speak disabled by policy".to_owned()),
        },
    };
    assert_eq!(
        daemon
            .state
            .tool_catalog
            .invoke(&deny_binding, "speak", json!({ "text": "hello" })),
        Err(ToolCallError::Denied {
            message: "voice speak disabled by policy".to_owned()
        })
    );

    // Ensure DEFAULT_SAMPLE_RATE_HZ is referenced cleanly.
    assert_eq!(DEFAULT_SAMPLE_RATE_HZ, 16_000);

    daemon.shutdown().await;
}

#[tokio::test]
async fn voice_audio_chunk_bounds_and_buffer_overflow_errors() {
    use lyrel_daemon::speech::voice_session::{
        ERR_BUFFER_OVERFLOW, ERR_CHUNK_TOO_LARGE, MAX_VOICE_CHUNK_RAW_BYTES,
        MAX_VOICE_SPEECH_BUFFER_BYTES,
    };

    let daemon = TestDaemon::start().await;
    daemon.enable_voice_mode_and_download_models();
    let agent_id = daemon.create_target_agent().await;

    let mut ws = open_ws_owner(daemon.addr, "voice-bounds-owner").await;
    send_session(
        &mut ws,
        json!({
            "type": "set_voice_mode",
            "enabled": true,
            "agentId": agent_id,
            "requestId": "req-bounds"
        }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| {
        m["type"] == "voice_input_state" && m["payload"]["state"] == "listening"
    })
    .await;

    // 1. Oversized single chunk rejected before decoding with chunk_too_large.
    let oversized_b64 = "A".repeat((MAX_VOICE_CHUNK_RAW_BYTES * 4) / 3 + 16);
    send_session(
        &mut ws,
        json!({
            "type": "voice_audio_chunk",
            "audio": oversized_b64,
            "format": "audio/pcm;rate=16000;bits=16",
            "isLast": false
        }),
    )
    .await;
    let chunk_err = recv_session_matching(&mut ws, |m| m["type"] == "rpc_error").await;
    assert_eq!(chunk_err["payload"]["code"], ERR_CHUNK_TOO_LARGE);

    // 2. Accumulating chunks past MAX_VOICE_SPEECH_BUFFER_BYTES fails with buffer_overflow.
    let four_mib_chunk = make_pcm_chunk(VAD_SENTINEL_SILENCE, MAX_VOICE_CHUNK_RAW_BYTES / 2);
    let encoded_chunk = STANDARD.encode(&four_mib_chunk);
    let chunks_to_overflow = (MAX_VOICE_SPEECH_BUFFER_BYTES / MAX_VOICE_CHUNK_RAW_BYTES) + 1;

    let mut saw_overflow = false;
    for _ in 0..chunks_to_overflow {
        send_session(
            &mut ws,
            json!({
                "type": "voice_audio_chunk",
                "audio": encoded_chunk,
                "format": "audio/pcm;rate=16000;bits=16",
                "isLast": false
            }),
        )
        .await;
    }
    let overflow_err = recv_session_matching(&mut ws, |m| {
        m["type"] == "rpc_error" && m["payload"]["code"] == ERR_BUFFER_OVERFLOW
    })
    .await;
    if overflow_err["payload"]["code"] == ERR_BUFFER_OVERFLOW {
        saw_overflow = true;
    }
    assert!(saw_overflow);

    daemon.shutdown().await;
}
