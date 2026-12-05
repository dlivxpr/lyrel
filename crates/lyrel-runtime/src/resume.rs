use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;

use lyrel_protocol::core::program_resume::{
    MAX_OSC_7577_PAYLOAD, MAX_TIMESTAMP_SKEW_SECS, PaneResumeToken, ResumeOp, parse_osc_7577,
};

pub(crate) struct Resume {
    token: PaneResumeToken,
    rex: String,
    candidate: Vec<u8>,
    escape: bool,
    in_osc: bool,
    last: u64,
    pub(crate) verified: bool,
}

impl Resume {
    pub(crate) fn new(token: String, rex: String) -> Self {
        Self {
            token: PaneResumeToken::from_secret(token),
            rex,
            candidate: Vec::new(),
            escape: false,
            in_osc: false,
            last: 0,
            verified: false,
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8], pid: u32) {
        for &byte in bytes {
            if self.in_osc {
                if byte == 7 || self.escape && byte == b'\\' {
                    self.verify(pid);
                    self.candidate.clear();
                    self.in_osc = false;
                    self.escape = false;
                    continue;
                }
                if self.escape || self.candidate.len() >= MAX_OSC_7577_PAYLOAD {
                    self.candidate.clear();
                    self.in_osc = false;
                } else if byte != 27 {
                    self.candidate.push(byte);
                }
            } else if self.escape && byte == b']' {
                self.in_osc = true;
            }
            self.escape = byte == 27;
        }
    }

    fn verify(&mut self, pid: u32) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let Ok(report) = parse_osc_7577(&self.candidate) else {
            self.verify_rex(pid, now);
            return;
        };
        if report.pid == pid
            && report.ts > self.last
            && now.abs_diff(report.ts) <= MAX_TIMESTAMP_SKEW_SECS
            && self.token.verify_mac(
                report.op,
                report.pid,
                report.ts,
                report.cwd.as_deref(),
                &report.argv,
                &report.mac,
            )
        {
            self.last = report.ts;
            self.verified = report.op == ResumeOp::Set;
        }
    }

    fn verify_rex(&mut self, pid: u32, now: u64) {
        let Some(raw) = self
            .candidate
            .strip_prefix(b"7577;")
            .and_then(|b| std::str::from_utf8(b).ok())
        else {
            return;
        };
        let Some((body, tag)) = raw.rsplit_once(":mac=") else {
            return;
        };
        if tag.len() != 64
            || !tag
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return;
        }
        let mut mac = Sha256::new();
        mac.update(body);
        mac.update(b":");
        mac.update(self.rex.as_bytes());
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut expected = [0; 64];
        for (pair, byte) in expected.chunks_exact_mut(2).zip(mac.finalize()) {
            pair[0] = HEX[usize::from(byte >> 4)];
            pair[1] = HEX[usize::from(byte & 15)];
        }
        if !bool::from(expected.as_slice().ct_eq(tag.as_bytes())) {
            return;
        }

        let mut fields = std::collections::BTreeMap::new();
        for field in body.split(':') {
            let Some((key, value)) = field.split_once('=') else {
                return;
            };
            if key.is_empty()
                || !key.bytes().all(|b| b.is_ascii_lowercase())
                || key == "mac"
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b))
                || fields.insert(key, value).is_some()
            {
                return;
            }
        }
        let Some(timestamp) = fields.get("time").and_then(|time| time.parse::<u64>().ok()) else {
            return;
        };
        if fields.get("pid").and_then(|id| id.parse::<u32>().ok()) != Some(pid)
            || timestamp <= self.last
            || now.abs_diff(timestamp) > 60
        {
            return;
        }
        if fields.get("need").is_some_and(|need| {
            need.split(',').any(|key| {
                !matches!(
                    key,
                    "pid" | "time" | "mac" | "argv" | "clear" | "cwd" | "need"
                )
            })
        }) {
            return;
        }
        if fields.get("cwd").is_some_and(|cwd| {
            !decode(cwd).is_some_and(|cwd| std::path::Path::new(&cwd).is_absolute())
        }) {
            return;
        }
        let verified = match (fields.get("clear"), fields.get("argv")) {
            (Some(&"1"), None) => false,
            (None, Some(argv)) => {
                let mut args = argv.split(',');
                let Some(program) = args.next().and_then(decode) else {
                    return;
                };
                if program.is_empty()
                    || program.starts_with('-')
                    || (program.contains(['/', '\\', ':'])
                        && !std::path::Path::new(&program).is_absolute())
                    || args.any(|arg| decode(arg).is_none())
                {
                    return;
                }
                true
            }
            _ => return,
        };
        self.last = timestamp;
        self.verified = verified;
    }
}

fn decode(value: &str) -> Option<String> {
    let bytes = STANDARD
        .decode(value)
        .or_else(|_| STANDARD_NO_PAD.decode(value))
        .ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    (!decoded.chars().any(|c| c.is_control())).then_some(decoded)
}
