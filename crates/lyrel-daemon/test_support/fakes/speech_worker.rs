use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::thread;
use std::time::Duration;

fn arg_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn write_json_line(out: &mut io::StdoutLock<'_>, v: &Value) {
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    let kind = arg_val(&args, "--kind").unwrap_or("speech");
    if kind == "ext-stt" {
        let mut raw = String::new();
        io::stdin().read_to_string(&mut raw).unwrap_or_default();
        let req: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let model_path = env::var("LYREL_SPEECH_MODEL_PATH").unwrap_or_default();
        if model_path.is_empty() || !Path::new(&model_path).exists() {
            eprintln!("missing LYREL_SPEECH_MODEL_PATH");
            std::process::exit(2);
        }
        let sr = req.get("sample_rate").and_then(Value::as_u64).unwrap_or(0);
        let prompt = req.get("prompt").and_then(Value::as_str).unwrap_or("");
        println!(
            "{}",
            json!({
                "text": format!("external-stt rate={sr} prompt={prompt}"),
                "language": "en"
            })
        );
        return;
    }

    let marker = arg_val(&args, "--marker").map(str::to_owned);
    let counter = arg_val(&args, "--counter").map(str::to_owned);
    let fail_on = arg_val(&args, "--fail-on")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let crash_on_fail = args.iter().any(|a| a == "--crash");
    let delay_ms = arg_val(&args, "--delay-ms")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if kind == "oversized" {
            let chunk = vec![b'x'; 65536];
            let mut rem = 17_000_000usize;
            while rem > 0 {
                let n = rem.min(chunk.len());
                if out.write_all(&chunk[..n]).is_err() {
                    break;
                }
                rem -= n;
            }
            let _ = out.write_all(b"\n");
            let _ = out.flush();
            continue;
        }

        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let ty = req.get("type").and_then(Value::as_str).unwrap_or("");
        let id = req.get("id").cloned().unwrap_or(Value::Null);

        match ty {
            "health" => {
                let backend = match kind {
                    "dictation" => "fake-stt",
                    "voice" => "fake-voice",
                    _ => "fake",
                };
                write_json_line(
                    &mut out,
                    &json!({
                        "status": "ok",
                        "id": id,
                        "result": { "backend": backend, "pid": std::process::id() }
                    }),
                );
            }
            "stt" => match kind {
                "dictation" => {
                    let mut count = 0u64;
                    if let Some(ref p) = counter
                        && let Ok(raw) = fs::read_to_string(p)
                        && let Ok(n) = raw.trim().parse::<u64>()
                    {
                        count = n;
                    }
                    count += 1;
                    if let Some(ref p) = counter {
                        let _ = fs::write(p, count.to_string());
                    }
                    if delay_ms > 0 {
                        thread::sleep(Duration::from_millis(delay_ms));
                    }
                    if fail_on > 0 && count == fail_on {
                        if crash_on_fail {
                            std::process::exit(42);
                        }
                        write_json_line(
                            &mut out,
                            &json!({
                                "status": "error",
                                "id": id,
                                "code": "stt_provider_failed",
                                "message": "simulated STT failure",
                                "retryable": true
                            }),
                        );
                        continue;
                    }
                    let audio_len = req
                        .get("audio_b64")
                        .and_then(Value::as_str)
                        .and_then(|s| B64.decode(s).ok())
                        .map(|b| b.len())
                        .unwrap_or(0);
                    let sr = req.get("sample_rate").and_then(Value::as_u64).unwrap_or(0);
                    let prompt = req.get("prompt").and_then(Value::as_str).unwrap_or("");
                    let prompt_part = if prompt.is_empty() {
                        String::new()
                    } else {
                        format!(" prompt={prompt}")
                    };
                    let text = format!("seg{count} rate={sr} bytes={audio_len}{prompt_part}");
                    write_json_line(
                        &mut out,
                        &json!({
                            "status": "ok",
                            "id": id,
                            "result": { "text": text, "language": "en" }
                        }),
                    );
                }
                "voice" => {
                    write_json_line(
                        &mut out,
                        &json!({
                            "status": "ok",
                            "id": id,
                            "result": { "text": "hello voice agent", "language": "en" }
                        }),
                    );
                }
                _ => {
                    if let Some(ref m) = marker
                        && !Path::new(m).exists()
                    {
                        let _ = fs::write(m, "crashed-once");
                        std::process::exit(42);
                    }
                    write_json_line(
                        &mut out,
                        &json!({
                            "status": "ok",
                            "id": id,
                            "result": { "text": "recovered from crash", "language": "en" }
                        }),
                    );
                }
            },
            "tts" => {
                let bytes = if kind == "voice" {
                    let mut b = vec![0u8; 12800];
                    for chunk in b.as_chunks_mut::<2>().0 {
                        chunk[0] = 0x20;
                        chunk[1] = 0x00;
                    }
                    b
                } else {
                    vec![0, 0, 16, 0, 32, 0, 0, 0]
                };
                write_json_line(
                    &mut out,
                    &json!({
                        "status": "ok",
                        "id": id,
                        "result": {
                            "audio_b64": B64.encode(bytes),
                            "sample_rate": 16000,
                            "format": "audio/pcm;rate=16000;bits=16"
                        }
                    }),
                );
            }
            "vad_step" => {
                let (evt, is_speech, prob) = if kind == "voice" {
                    let raw = req
                        .get("audio_b64")
                        .and_then(Value::as_str)
                        .and_then(|s| B64.decode(s).ok())
                        .unwrap_or_default();
                    let first = if raw.len() >= 2 {
                        i16::from_le_bytes([raw[0], raw[1]])
                    } else {
                        0
                    };
                    match first {
                        0x7777 => ("speech_started", true, 0.99),
                        0x2222 => ("speech_stopped", false, 0.05),
                        0x0000 => ("silence", false, 0.01),
                        _ => ("voice_active", true, 0.85),
                    }
                } else {
                    ("speech_started", true, 0.9)
                };
                write_json_line(
                    &mut out,
                    &json!({
                        "status": "ok",
                        "id": id,
                        "result": {
                            "probability": prob,
                            "is_speech": is_speech,
                            "event": evt
                        }
                    }),
                );
            }
            "shutdown" => {
                write_json_line(
                    &mut out,
                    &json!({ "status": "ok", "id": id, "result": { "ok": true } }),
                );
                break;
            }
            _ => {}
        }
    }
}
