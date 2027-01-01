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

pub fn run() {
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
