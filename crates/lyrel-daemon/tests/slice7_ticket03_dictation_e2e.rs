//! Black-box E2E tests for Slice 7 Ticket 03:
//! `dictation-stream-manager` state machine, WebSocket `dictation_stream_*` RPC lifecycle,
//! out-of-order `seq` reassembly, `15s` auto-commit + silence peak `300` segmentation,
//! dynamic finish timeout formula, `transcriptionPrompt` forwarding, cancel/error semantics,
//! `WorkspaceWrite` authorization, `recording_state` compatibility, disconnect cleanup,
//! and the reusable `transcribe_pcm_stream` diagnostic API.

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
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::proxy::ProxyConfig;
use lyrel_daemon::speech::SpeechService;
use lyrel_daemon::speech::audio::{
    DEFAULT_SAMPLE_RATE_HZ, encode_pcm16_mono_wav, parse_pcm16_mono_wav,
};
use lyrel_daemon::speech::dictation::compute_finish_timeout_ms;
use lyrel_daemon::speech::local_worker::{LocalSpeechWorkerClient, SpeechWorkerLaunchSpec};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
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

fn make_constant_peak_pcm16le(sample_rate: u32, duration_ms: u32, peak: i16) -> Vec<u8> {
    let samples = ((u64::from(sample_rate) * u64::from(duration_ms)) / 1000) as usize;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let v = if i % 2 == 0 { peak } else { -peak };
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn make_silence_pcm16le(sample_rate: u32, duration_ms: u32) -> Vec<u8> {
    let samples = ((u64::from(sample_rate) * u64::from(duration_ms)) / 1000) as usize;
    vec![0u8; samples * 2]
}

#[derive(Clone, Default)]
struct FakeWorkerOpts {
    fail_on_call: Option<usize>,
    crash_on_call: bool,
    delay_ms: u64,
}

fn create_fake_stt_worker(
    dir: &Path,
    counter_path: &Path,
    opts: FakeWorkerOpts,
) -> SpeechWorkerLaunchSpec {
    let fail_on = opts.fail_on_call.unwrap_or(0);
    let crash = if opts.crash_on_call { 1 } else { 0 };
    let delay_ms = opts.delay_ms;

    #[cfg(windows)]
    {
        let script = dir.join("fake-dictation-worker.ps1");
        let counter_escaped = counter_path.to_string_lossy().replace('\'', "''");
        let body = format!(
            r#"$ErrorActionPreference = 'Stop'
$counterPath = '{counter_escaped}'
$failOn = {fail_on}
$crashOnFail = {crash}
$delayMs = {delay_ms}
$reader = [Console]::In
while ($null -ne ($line = $reader.ReadLine())) {{
    if ([string]::IsNullOrWhiteSpace($line)) {{ continue }}
    $req = $line | ConvertFrom-Json
    switch ($req.type) {{
        'health' {{
            $resp = @{{ status = 'ok'; id = $req.id; result = @{{ backend = 'fake-stt'; pid = $PID }} }} | ConvertTo-Json -Compress -Depth 6
            [Console]::Out.WriteLine($resp)
            [Console]::Out.Flush()
        }}
        'stt' {{
            $count = 0
            if (Test-Path $counterPath) {{
                $raw = (Get-Content -Raw $counterPath).Trim()
                if ($raw -match '^\d+$') {{ $count = [int]$raw }}
            }}
            $count = $count + 1
            Set-Content -Path $counterPath -Value $count -NoNewline
            if ($delayMs -gt 0) {{ Start-Sleep -Milliseconds $delayMs }}
            if ($failOn -gt 0 -and $count -eq $failOn) {{
                if ($crashOnFail -eq 1) {{
                    [Environment]::Exit(42)
                }}
                $resp = @{{ status = 'error'; id = $req.id; code = 'stt_provider_failed'; message = 'simulated STT failure'; retryable = $true }} | ConvertTo-Json -Compress -Depth 6
                [Console]::Out.WriteLine($resp)
                [Console]::Out.Flush()
                continue
            }}
            $audioBytes = [Convert]::FromBase64String($req.audio_b64)
            $promptPart = ''
            if ($null -ne $req.prompt -and $req.prompt.Length -gt 0) {{
                $promptPart = " prompt=$($req.prompt)"
            }}
            $text = "seg$count rate=$($req.sample_rate) bytes=$($audioBytes.Length)$promptPart"
            $resp = @{{ status = 'ok'; id = $req.id; result = @{{ text = $text; language = 'en' }} }} | ConvertTo-Json -Compress -Depth 6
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
        let script = dir.join("fake-dictation-worker.sh");
        let body = format!(
            r#"#!/usr/bin/env sh
counter_path="{counter}"
fail_on={fail_on}
crash_on_fail={crash}
delay_ms={delay_ms}
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"health"'*)
      printf '{{"status":"ok","id":"%s","result":{{"backend":"fake-stt","pid":%s}}}}\n' "$id" "$$"
      ;;
    *'"type":"stt"'*)
      count=0
      if [ -f "$counter_path" ]; then count=$(cat "$counter_path"); fi
      count=$((count + 1))
      printf '%s' "$count" > "$counter_path"
      if [ "$delay_ms" -gt 0 ]; then sleep "$(awk "BEGIN{{print $delay_ms/1000}}")"; fi
      if [ "$fail_on" -gt 0 ] && [ "$count" -eq "$fail_on" ]; then
        if [ "$crash_on_fail" -eq 1 ]; then exit 42; fi
        printf '{{"status":"error","id":"%s","code":"stt_provider_failed","message":"simulated STT failure","retryable":true}}\n' "$id"
        continue
      fi
      sr=$(printf '%s' "$line" | sed -n 's/.*"sample_rate":\([0-9]*\).*/\1/p')
      prompt=$(printf '%s' "$line" | sed -n 's/.*"prompt":"\([^"]*\)".*/\1/p')
      b64=$(printf '%s' "$line" | sed -n 's/.*"audio_b64":"\([^"]*\)".*/\1/p')
      bytes=$(printf '%s' "$b64" | base64 -d 2>/dev/null | wc -c | tr -d ' ')
      if [ -n "$prompt" ]; then
        text="seg${{count}} rate=${{sr}} bytes=${{bytes}} prompt=${{prompt}}"
      else
        text="seg${{count}} rate=${{sr}} bytes=${{bytes}}"
      fi
      printf '{{"status":"ok","id":"%s","result":{{"text":"%s","language":"en"}}}}\n' "$id" "$text"
      ;;
    *'"type":"shutdown"'*)
      printf '{{"status":"ok","id":"%s","result":{{"ok":true}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
            counter = counter_path.display(),
            fail_on = fail_on,
            crash = crash,
            delay_ms = delay_ms,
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

struct TestDaemon {
    _home: TempDir,
    server: DaemonHttpServer,
    state: Arc<SharedDaemonState>,
    addr: SocketAddr,
    counter_path: PathBuf,
}

impl TestDaemon {
    async fn start_with(opts: FakeWorkerOpts, auto_commit_seconds: Option<u64>) -> Self {
        let home = TempDir::new().expect("temp LYREL_HOME");
        let home_path: PathBuf = home.path().to_path_buf();
        let counter_path = home_path.join("stt_calls.count");
        let spec = create_fake_stt_worker(&home_path, &counter_path, opts);

        let db = Arc::new(DaemonDatabase::open(&home_path.join("lyrel.db")).expect("open db"));
        let keypair = DaemonKeyPair::load_or_generate(&home_path).expect("keypair");
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home_path.clone(),
            "srv_dict_test".to_owned(),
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

        let fake_worker = Arc::new(
            LocalSpeechWorkerClient::with_launch_spec(
                home_path.clone(),
                Arc::clone(&base_state.managed_processes),
                spec,
            )
            .with_request_timeout(Duration::from_secs(10)),
        );
        let mut speech_service = SpeechService::new(
            home_path,
            Arc::clone(&base_state.daemon_config),
            Arc::clone(&base_state.managed_processes),
            ProxyConfig::default(),
        )
        .with_local_worker(fake_worker);
        if let Some(secs) = auto_commit_seconds {
            speech_service = speech_service.with_dictation_auto_commit_seconds(secs);
        }

        let state = Arc::new(base_state.with_speech(Arc::new(speech_service)));
        let server = DaemonHttpServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            Arc::clone(&state),
            HttpServerConfig {
                server_id: "srv_dict_test".to_owned(),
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
            server,
            state,
            addr,
            counter_path,
        }
    }

    fn stt_call_count(&self) -> usize {
        fs::read_to_string(&self.counter_path)
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0)
    }

    async fn shutdown(self) {
        self.state.speech.shutdown().await;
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

async fn recv_session(ws: &mut WsStream) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Some(Ok(Message::Text(txt))) = ws.next().await else {
                panic!("WS closed while waiting for frame");
            };
            let env: Value = serde_json::from_str(&txt).unwrap();
            if env["type"] == "session" {
                return env["message"].clone();
            }
        }
    })
    .await
    .expect("timed out waiting for WS session frame")
}

async fn recv_session_matching<F>(ws: &mut WsStream, pred: F) -> Value
where
    F: Fn(&Value) -> bool,
{
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let msg = recv_session(ws).await;
            if pred(&msg) {
                return msg;
            }
        }
    })
    .await
    .expect("timed out waiting for matching WS session frame")
}

async fn assert_no_final_for(ws: &mut WsStream, dictation_id: &str, window: Duration) {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return;
        }
        match tokio::time::timeout(remaining, ws.next()).await {
            Err(_) => return,
            Ok(Some(Ok(Message::Text(txt)))) => {
                let env: Value = serde_json::from_str(&txt).unwrap();
                if env["type"] == "session"
                    && env["message"]["type"] == "dictation_stream_final"
                    && env["message"]["payload"]["dictationId"] == dictation_id
                {
                    panic!("unexpected dictation_stream_final for {dictation_id}: {env}");
                }
            }
            Ok(None) => return,
            Ok(_) => {}
        }
    }
}

#[tokio::test]
async fn out_of_order_reassembly_resampling_ack_prompt_and_finish_ordering() {
    let d = TestDaemon::start_with(FakeWorkerOpts::default(), None).await;
    let mut ws = open_ws_owner(d.addr, "owner-ooo").await;

    // 48 kHz chunks resampled to 16 kHz (50ms @ 16kHz = 800 samples = 1600 bytes per chunk -> 3 chunks = 4800 bytes)
    let c0 = STANDARD.encode(make_sine_pcm16le(48_000, 440.0, 50, 4_000));
    let c1 = STANDARD.encode(make_sine_pcm16le(48_000, 660.0, 50, 4_000));
    let c2 = STANDARD.encode(make_sine_pcm16le(48_000, 880.0, 50, 4_000));

    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-ooo-1",
            "format": "audio/pcm;rate=48000;bits=16",
            "transcriptionPrompt": "Lyrel daemon NSH"
        }),
    )
    .await;

    // Top-level recording_state stays accepted and does not perturb the stream.
    ws.send(Message::Text(
        json!({ "type": "recording_state", "isRecording": true })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();

    // Send seq 2 -> ack -1
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-ooo-1", "seq": 2, "audio": c2, "format": "audio/pcm;rate=48000;bits=16" }),
    )
    .await;
    let ack = recv_session(&mut ws).await;
    assert_eq!(ack["type"], "dictation_stream_ack");
    assert_eq!(ack["payload"]["ackSeq"], -1);

    // Send seq 0 -> ack 0
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-ooo-1", "seq": 0, "audio": c0, "format": "audio/pcm;rate=48000;bits=16" }),
    )
    .await;
    let ack = recv_session(&mut ws).await;
    assert_eq!(ack["type"], "dictation_stream_ack");
    assert_eq!(ack["payload"]["ackSeq"], 0);

    // Duplicate seq 0 and duplicate queued seq 2 keep ackSeq unchanged and are ignored.
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-ooo-1", "seq": 0, "audio": c0, "format": "audio/pcm;rate=48000;bits=16" }),
    )
    .await;
    let ack_dup0 = recv_session(&mut ws).await;
    assert_eq!(ack_dup0["payload"]["ackSeq"], 0);

    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-ooo-1", "seq": 2, "audio": c2, "format": "audio/pcm;rate=48000;bits=16" }),
    )
    .await;
    let ack_dup2 = recv_session(&mut ws).await;
    assert_eq!(ack_dup2["payload"]["ackSeq"], 0);

    // Send seq 1 -> advances contiguously across buffered seq 2 -> ack 2
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-ooo-1", "seq": 1, "audio": c1, "format": "audio/pcm;rate=48000;bits=16" }),
    )
    .await;
    let ack = recv_session(&mut ws).await;
    assert_eq!(ack["type"], "dictation_stream_ack");
    assert_eq!(ack["payload"]["ackSeq"], 2);

    // Finish -> finish_accepted MUST arrive before final
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_finish", "dictationId": "dict-ooo-1", "finalSeq": 2 }),
    )
    .await;
    let accepted = recv_session(&mut ws).await;
    assert_eq!(accepted["type"], "dictation_stream_finish_accepted");
    assert_eq!(accepted["payload"]["dictationId"], "dict-ooo-1");
    assert_eq!(
        accepted["payload"]["timeoutMs"].as_u64(),
        Some(compute_finish_timeout_ms(1, 4800.0 / 32_000.0, 0))
    );

    let final_msg = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_final" && m["payload"]["dictationId"] == "dict-ooo-1"
    })
    .await;
    let text = final_msg["payload"]["text"].as_str().unwrap();
    assert!(
        text.contains("rate=16000"),
        "expected 16kHz resampled rate, got: {text}"
    );
    assert!(
        text.contains("bytes=4800"),
        "expected 4800 bytes, got: {text}"
    );
    assert!(
        text.contains("prompt=Lyrel daemon NSH"),
        "expected transcriptionPrompt forwarded, got: {text}"
    );
    assert_eq!(d.state.speech.dictation.active_stream_count(), 0);

    // Backward compatibility: omitting transcriptionPrompt works identically.
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-no-prompt",
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let short_b64 = STANDARD.encode(make_sine_pcm16le(16_000, 440.0, 50, 4_000));
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-no-prompt", "seq": 0, "audio": short_b64, "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| m["type"] == "dictation_stream_ack").await;
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_finish", "dictationId": "dict-no-prompt", "finalSeq": 0 }),
    )
    .await;
    let final_no_prompt = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_final" && m["payload"]["dictationId"] == "dict-no-prompt"
    })
    .await;
    assert!(
        !final_no_prompt["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("prompt=")
    );

    d.shutdown().await;
}

#[tokio::test]
async fn packet_loss_dynamic_finish_timeout_and_cancel_suppresses_final() {
    let d = TestDaemon::start_with(FakeWorkerOpts::default(), None).await;
    let mut ws = open_ws_owner(d.addr, "owner-loss").await;

    let half_sec = STANDARD.encode(make_sine_pcm16le(16_000, 440.0, 500, 4_000));
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-loss",
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;

    // Send seq 0, 2, 4 (missing 1, 3, and 5 relative to finalSeq = 5).
    for seq in [0u64, 2, 4] {
        send_session(
            &mut ws,
            json!({
                "type": "dictation_stream_chunk",
                "dictationId": "dict-loss",
                "seq": seq,
                "audio": half_sec,
                "format": "audio/pcm;rate=16000;bits=16"
            }),
        )
        .await;
        let ack = recv_session(&mut ws).await;
        assert_eq!(ack["type"], "dictation_stream_ack");
        assert_eq!(ack["payload"]["ackSeq"], 0);
    }

    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_finish",
            "dictationId": "dict-loss",
            "finalSeq": 5
        }),
    )
    .await;
    let accepted = recv_session(&mut ws).await;
    assert_eq!(accepted["type"], "dictation_stream_finish_accepted");
    // 1 pending segment (seq 0) + 1.5s buffered audio (seq 0 + 2 + 4) + 3 missing seqs (1, 3, 5)
    let expected = compute_finish_timeout_ms(1, 1.5, 3);
    assert_eq!(accepted["payload"]["timeoutMs"].as_u64(), Some(expected));
    assert_eq!(expected, 10_000 + 15_000 + 2_250 + 750);

    // Cancel immediately clears buffers and emits NO dictation_stream_final.
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_cancel", "dictationId": "dict-loss" }),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while d.state.speech.dictation.active_stream_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("stream removed on cancel");
    assert_no_final_for(&mut ws, "dict-loss", Duration::from_millis(250)).await;

    d.shutdown().await;
}

#[tokio::test]
async fn auto_commit_ceiling_and_silence_peak_300_threshold_emit_partials() {
    let d = TestDaemon::start_with(FakeWorkerOpts::default(), Some(1)).await;
    let mut ws = open_ws_owner(d.addr, "owner-seg").await;

    // 1. Continuous 1.1s loud audio (peak 4000 >= 300) triggers 1s auto-commit ceiling.
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-auto",
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let loud_1_1s = STANDARD.encode(make_constant_peak_pcm16le(16_000, 1_100, 4_000));
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_chunk",
            "dictationId": "dict-auto",
            "seq": 0,
            "audio": loud_1_1s,
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let partial1 = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_partial" && m["payload"]["dictationId"] == "dict-auto"
    })
    .await;
    assert!(
        partial1["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("seg1")
    );

    // Cancel after verifying partial.
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_cancel", "dictationId": "dict-auto" }),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while d.state.speech.dictation.active_stream_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // 2. Peak 300 is treated as speech (does NOT trigger silence cut); peak 299 IS silence.
    let calls_before = d.stt_call_count();
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-sil-300",
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let edge_speech = STANDARD.encode(make_constant_peak_pcm16le(16_000, 400, 300));
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_chunk",
            "dictationId": "dict-sil-300",
            "seq": 0,
            "audio": edge_speech,
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_ack" && m["payload"]["dictationId"] == "dict-sil-300"
    })
    .await;
    assert_eq!(
        d.stt_call_count(),
        calls_before,
        "peak=300 must not commit as silence"
    );

    let edge_silence = STANDARD.encode(make_constant_peak_pcm16le(16_000, 350, 299));
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_chunk",
            "dictationId": "dict-sil-300",
            "seq": 1,
            "audio": edge_silence,
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let sil_partial = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_partial" && m["payload"]["dictationId"] == "dict-sil-300"
    })
    .await;
    assert!(
        sil_partial["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("rate=16000")
    );
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_cancel", "dictationId": "dict-sil-300" }),
    )
    .await;

    // 3. Pure silence hitting auto-commit ceiling discards without invoking STT.
    let calls_before_sil = d.stt_call_count();
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-pure-sil",
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let pure_sil = STANDARD.encode(make_silence_pcm16le(16_000, 1_100));
    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_chunk",
            "dictationId": "dict-pure-sil",
            "seq": 0,
            "audio": pure_sil,
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_ack" && m["payload"]["dictationId"] == "dict-pure-sil"
    })
    .await;
    assert_eq!(d.stt_call_count(), calls_before_sil);
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_cancel", "dictationId": "dict-pure-sil" }),
    )
    .await;

    d.shutdown().await;
}

#[tokio::test]
async fn provider_failure_preserves_committed_text_and_suppresses_final() {
    let d = TestDaemon::start_with(
        FakeWorkerOpts {
            fail_on_call: Some(2),
            crash_on_call: false,
            delay_ms: 0,
        },
        Some(1),
    )
    .await;
    let mut ws = open_ws_owner(d.addr, "owner-fail").await;

    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-err-preserve",
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;

    // Segment 1 succeeds via silence cut.
    let burst = STANDARD.encode(make_constant_peak_pcm16le(16_000, 200, 5_000));
    let silence = STANDARD.encode(make_silence_pcm16le(16_000, 350));
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-err-preserve", "seq": 0, "audio": burst, "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| m["type"] == "dictation_stream_ack").await;
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-err-preserve", "seq": 1, "audio": silence, "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let partial = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_partial"
            && m["payload"]["dictationId"] == "dict-err-preserve"
    })
    .await;
    let seg1_text = partial["payload"]["text"].as_str().unwrap().to_owned();
    assert!(seg1_text.contains("seg1"));

    // Segment 2 fails in STT provider; error must preserve seg1_text.
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-err-preserve", "seq": 2, "audio": burst, "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| m["type"] == "dictation_stream_ack").await;
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_finish", "dictationId": "dict-err-preserve", "finalSeq": 2 }),
    )
    .await;

    let err_msg = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_error" && m["payload"]["dictationId"] == "dict-err-preserve"
    })
    .await;
    assert_eq!(err_msg["payload"]["code"], "speech_worker_error");
    assert_eq!(err_msg["payload"]["retryable"], true);
    assert_eq!(err_msg["payload"]["committedText"], seg1_text);
    assert_eq!(d.state.speech.dictation.active_stream_count(), 0);
    assert_no_final_for(&mut ws, "dict-err-preserve", Duration::from_millis(200)).await;

    d.shutdown().await;
}

#[tokio::test]
async fn worker_crash_mid_stream_preserves_committed_text_and_daemon_stays_alive() {
    let d = TestDaemon::start_with(
        FakeWorkerOpts {
            fail_on_call: Some(2),
            crash_on_call: true,
            delay_ms: 0,
        },
        Some(1),
    )
    .await;
    let mut ws = open_ws_owner(d.addr, "owner-crash").await;

    send_session(
        &mut ws,
        json!({
            "type": "dictation_stream_start",
            "dictationId": "dict-crash",
            "format": "audio/pcm;rate=16000;bits=16"
        }),
    )
    .await;

    let burst = STANDARD.encode(make_constant_peak_pcm16le(16_000, 200, 5_000));
    let silence = STANDARD.encode(make_silence_pcm16le(16_000, 350));
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-crash", "seq": 0, "audio": burst, "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| m["type"] == "dictation_stream_ack").await;
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-crash", "seq": 1, "audio": silence, "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let partial = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_partial" && m["payload"]["dictationId"] == "dict-crash"
    })
    .await;
    let seg1_text = partial["payload"]["text"].as_str().unwrap().to_owned();

    // Segment 2 crashes the worker subprocess (exit 42).
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-crash", "seq": 2, "audio": burst, "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| m["type"] == "dictation_stream_ack").await;
    send_session(
        &mut ws,
        json!({ "type": "dictation_stream_finish", "dictationId": "dict-crash", "finalSeq": 2 }),
    )
    .await;

    let err_msg = recv_session_matching(&mut ws, |m| {
        m["type"] == "dictation_stream_error" && m["payload"]["dictationId"] == "dict-crash"
    })
    .await;
    assert_eq!(err_msg["payload"]["retryable"], true);
    assert_eq!(err_msg["payload"]["committedText"], seg1_text);
    assert_no_final_for(&mut ws, "dict-crash", Duration::from_millis(200)).await;

    // Daemon stays alive and respawns worker cleanly on the next dictation stream.
    let recovered = d
        .state
        .speech
        .dictation
        .transcribe_pcm_stream(
            "dict-after-crash",
            &make_constant_peak_pcm16le(16_000, 200, 5_000),
            16_000,
            None,
            3_200,
        )
        .await
        .expect("daemon respawns worker after crash");
    assert!(recovered.text.contains("seg3"));

    d.shutdown().await;
}

#[tokio::test]
async fn disabled_dictation_malformed_input_authorization_and_disconnect_cleanup() {
    let d = TestDaemon::start_with(FakeWorkerOpts::default(), None).await;
    let mut owner_ws = open_ws_owner(d.addr, "owner-authz").await;

    // Enroll read-only Viewer device (lacks WorkspaceWrite).
    send_session(
        &mut owner_ws,
        json!({
            "type": "access.invitation.create.request",
            "requestId": "inv-viewer",
            "targetKind": "new_account",
            "targetLabel": "Viewer Dictation",
            "targetPermissions": PermissionPreset::Viewer.expand(),
        }),
    )
    .await;
    let inv = recv_session_matching(&mut owner_ws, |m| {
        m["type"] == "access.invitation.create.response"
            && m["payload"]["requestId"] == "inv-viewer"
    })
    .await;
    let token = inv["payload"]["token"].as_str().unwrap().to_owned();
    let mut viewer_ws = open_ws_with_device(d.addr, "viewer-dict", &[0x62u8; 32], &token).await;

    // All 4 dictation_stream_* messages must be denied with permission_denied for Viewer.
    for msg in [
        json!({ "type": "dictation_stream_start", "dictationId": "v1", "format": "audio/pcm;rate=16000;bits=16" }),
        json!({ "type": "dictation_stream_chunk", "dictationId": "v1", "seq": 0, "audio": "AAAA", "format": "audio/pcm;rate=16000;bits=16" }),
        json!({ "type": "dictation_stream_finish", "dictationId": "v1", "finalSeq": 0 }),
        json!({ "type": "dictation_stream_cancel", "dictationId": "v1" }),
    ] {
        send_session(&mut viewer_ws, msg).await;
        let denied = recv_session(&mut viewer_ws).await;
        assert_eq!(denied["type"], "rpc_error");
        assert_eq!(denied["payload"]["code"], "permission_denied");
    }

    // Invalid base64 & odd PCM byte length produce clean dictation_stream_error.
    send_session(
        &mut owner_ws,
        json!({ "type": "dictation_stream_start", "dictationId": "dict-bad-b64", "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    send_session(
        &mut owner_ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-bad-b64", "seq": 0, "audio": "!!!not-base64!!!", "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let b64_err = recv_session(&mut owner_ws).await;
    assert_eq!(b64_err["type"], "dictation_stream_error");
    assert_eq!(b64_err["payload"]["code"], "invalid_audio_encoding");

    send_session(
        &mut owner_ws,
        json!({ "type": "dictation_stream_start", "dictationId": "dict-odd", "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    send_session(
        &mut owner_ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-odd", "seq": 0, "audio": STANDARD.encode([1u8, 2, 3]), "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let odd_err = recv_session(&mut owner_ws).await;
    assert_eq!(odd_err["type"], "dictation_stream_error");
    assert_eq!(odd_err["payload"]["code"], "invalid_pcm_length");

    // Disconnect cleanup releases active streams owned by the closed socket.
    let mut temp_ws = open_ws_owner(d.addr, "owner-disconnect").await;
    send_session(
        &mut temp_ws,
        json!({ "type": "dictation_stream_start", "dictationId": "dict-leak-check", "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    send_session(
        &mut temp_ws,
        json!({ "type": "dictation_stream_chunk", "dictationId": "dict-leak-check", "seq": 0, "audio": STANDARD.encode(make_sine_pcm16le(16_000, 440.0, 50, 4_000)), "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let _ = recv_session_matching(&mut temp_ws, |m| {
        m["type"] == "dictation_stream_ack" && m["payload"]["dictationId"] == "dict-leak-check"
    })
    .await;
    assert_eq!(d.state.speech.dictation.active_stream_count(), 1);
    drop(temp_ws);
    tokio::time::timeout(Duration::from_secs(3), async {
        while d.state.speech.dictation.active_stream_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("disconnect cleanup should release owned dictation stream");

    // Disabling dictation in config rejects new streams with stable code `dictation_disabled`.
    d.state
        .speech
        .config
        .apply_patch(&json!({ "speech": { "dictation": { "enabled": false } } }))
        .unwrap();
    send_session(
        &mut owner_ws,
        json!({ "type": "dictation_stream_start", "dictationId": "dict-off", "format": "audio/pcm;rate=16000;bits=16" }),
    )
    .await;
    let disabled_err = recv_session(&mut owner_ws).await;
    assert_eq!(disabled_err["type"], "dictation_stream_error");
    assert_eq!(disabled_err["payload"]["code"], "dictation_disabled");

    d.shutdown().await;
}

#[tokio::test]
async fn transcribe_pcm_stream_reuses_exact_dictation_state_machine_for_wav() {
    let d = TestDaemon::start_with(FakeWorkerOpts::default(), Some(1)).await;
    let mut pcm = make_constant_peak_pcm16le(DEFAULT_SAMPLE_RATE_HZ, 200, 6_000);
    pcm.extend_from_slice(&make_silence_pcm16le(DEFAULT_SAMPLE_RATE_HZ, 400));
    pcm.extend_from_slice(&make_constant_peak_pcm16le(
        DEFAULT_SAMPLE_RATE_HZ,
        200,
        6_000,
    ));
    let wav = encode_pcm16_mono_wav(DEFAULT_SAMPLE_RATE_HZ, &pcm).expect("encode wav");
    let parsed = parse_pcm16_mono_wav(&wav).expect("parse wav");

    let summary = d
        .state
        .speech
        .dictation
        .transcribe_pcm_stream(
            "diag-wav-1",
            &parsed.pcm_data,
            parsed.sample_rate,
            Some("Lyrel CLI".to_owned()),
            3_200, // 100ms chunks
        )
        .await
        .expect("transcribe_pcm_stream ok");
    assert!(summary.ack_seq >= 0);
    assert!(!summary.partials.is_empty());
    assert!(summary.text.contains("seg1"));
    assert!(summary.text.contains("seg2"));
    assert!(summary.text.contains("prompt=Lyrel CLI"));
    assert_eq!(d.state.speech.dictation.active_stream_count(), 0);

    d.shutdown().await;
}

#[tokio::test]
async fn finish_stream_drops_pure_silence_without_calling_stt() {
    let d = TestDaemon::start_with(FakeWorkerOpts::default(), Some(1)).await;
    let calls_before = d.stt_call_count();
    let silence_pcm = make_silence_pcm16le(DEFAULT_SAMPLE_RATE_HZ, 400);

    let summary = d
        .state
        .speech
        .dictation
        .transcribe_pcm_stream(
            "diag-pure-silence",
            &silence_pcm,
            DEFAULT_SAMPLE_RATE_HZ,
            None,
            3_200,
        )
        .await
        .expect("pure silence finishes cleanly with empty text");
    assert_eq!(summary.text, "");
    assert!(summary.partials.is_empty());
    assert_eq!(
        d.stt_call_count(),
        calls_before,
        "pure silence must not enqueue an STT transcription job on finish"
    );

    d.shutdown().await;
}
