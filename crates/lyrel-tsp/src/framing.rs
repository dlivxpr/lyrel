//! Reverse terminal-to-program TSP framing (POSIX APC vs Windows ConPTY OSC 877 + C1 escaping).

use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReverseFraming {
    /// Standard POSIX PTY: `ESC _ tsp;<verb>;<body> ESC \`.
    #[default]
    Apc,
    /// Windows ConPTY: `ESC ] 877;tsp;<verb>;<escaped_body> ESC \` with C1
    /// control codepoints `U+0080..=U+009F` escaped as `\u0080..\u009f`.
    Osc877,
}

impl ReverseFraming {
    pub fn for_local_platform() -> Self {
        if cfg!(windows) {
            Self::Osc877
        } else {
            Self::Apc
        }
    }
}

/// Escapes C1 control codepoints `U+0080..=U+009F` as `\u0080`..`\u009f` so
/// Windows ConPTY input parsing never strips or misinterprets them.
pub fn escape_c1_for_osc877(json: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        let cp = ch as u32;
        if (0x80..=0x9f).contains(&cp) {
            let _ = write!(out, "\\u{cp:04x}");
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn encode_reverse(framing: ReverseFraming, verb: &str, body: &Value) -> Vec<u8> {
    let raw_json = serde_json::to_string(body).expect("TSP JSON payload serializes");
    match framing {
        ReverseFraming::Apc => {
            let mut out = Vec::with_capacity(raw_json.len() + 12);
            out.extend_from_slice(b"\x1b_tsp;");
            out.extend_from_slice(verb.as_bytes());
            out.push(b';');
            out.extend_from_slice(raw_json.as_bytes());
            out.extend_from_slice(b"\x1b\\");
            out
        }
        ReverseFraming::Osc877 => {
            let escaped = escape_c1_for_osc877(&raw_json);
            let mut out = Vec::with_capacity(escaped.len() + 16);
            out.extend_from_slice(b"\x1b]877;tsp;");
            out.extend_from_slice(verb.as_bytes());
            out.push(b';');
            out.extend_from_slice(escaped.as_bytes());
            out.extend_from_slice(b"\x1b\\");
            out
        }
    }
}

pub fn encode_reply(framing: ReverseFraming, body: &Value) -> Vec<u8> {
    encode_reverse(framing, "r", body)
}

pub fn encode_event(framing: ReverseFraming, body: &Value) -> Vec<u8> {
    encode_reverse(framing, "e", body)
}
