use std::path::{Path, PathBuf};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use lyrel_foundation::core::program_resume::{
    AcceptedResumeReport, AuthorizedResumeExec, MAX_OSC_7577_PAYLOAD, PaneResumeToken,
    RESUME_RULES_FILENAME, ResumeRefusal, ResumeTrustConfig, StoreDecision, StoredResumeRecord,
    authorize_accept, authorize_execute, authorize_store, parse_osc_7577,
};
use lyrel_wire::agent::{ResumeDecision, ResumeRecordSummary};
use lyrel_wire::terminal::Terminal;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;

use crate::store;

pub(crate) fn resume_file(terminal: Terminal) -> String {
    format!("terminal-resume-{}-v1.json", terminal.id)
}

pub(crate) fn load_stored(dir: &Path, terminal: Terminal) -> Option<StoredResumeRecord> {
    store::read::<StoredResumeRecord>(dir, &resume_file(terminal))
        .ok()
        .flatten()
}

pub(crate) fn save_stored(dir: &Path, terminal: Terminal, record: &StoredResumeRecord) {
    let _ = store::write(dir, &resume_file(terminal), record);
}

pub(crate) fn remove_stored(dir: &Path, terminal: Terminal) {
    let _ = std::fs::remove_file(dir.join(resume_file(terminal)));
}

pub(crate) fn summarize(record: &StoredResumeRecord) -> ResumeRecordSummary {
    ResumeRecordSummary {
        host: record.host.clone(),
        argv: record.argv.clone(),
        cwd: record.cwd.clone(),
        owning_pid: record.owning_pid,
        reported_ts: record.reported_ts,
        attempted: record.attempted,
    }
}

/// Loads `resume-rules.toml` (checking `LYREL_RESUME_RULES_PATH` first, then
/// `<state_dir>/resume-rules.toml`) and evaluates Stage 3 (`authorize_execute`).
pub(crate) fn evaluate_cold_resume(
    state_dir: &Path,
    terminal: Terminal,
    host_id: &str,
    record: &mut StoredResumeRecord,
) -> Result<AuthorizedResumeExec, ResumeRefusal> {
    let rules_path = std::env::var_os("LYREL_RESUME_RULES_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir.join(RESUME_RULES_FILENAME));
    let config_result = match std::fs::read_to_string(&rules_path) {
        Ok(text) => ResumeTrustConfig::parse_toml(&text),
        Err(_) => Err(ResumeRefusal::NoTrustRules),
    };
    let outcome = authorize_execute(record, config_result.as_ref(), host_id, None, |dir| {
        dir.is_dir()
    });
    // One-shot auto-attempt invariant: mark attempted immediately on disk.
    if !record.attempted {
        record.attempted = true;
        save_stored(state_dir, terminal, record);
    }
    outcome
}

pub(crate) struct Resume {
    token: PaneResumeToken,
    rex: String,
    state_dir: PathBuf,
    terminal: Terminal,
    host_id: String,
    is_local_pane: bool,
    candidate: Vec<u8>,
    escape: bool,
    in_osc: bool,
    last: Option<u64>,
    pub(crate) verified: bool,
    pub(crate) stored: Option<StoredResumeRecord>,
    pub(crate) decision: ResumeDecision,
}

impl Resume {
    pub(crate) fn new(
        token: String,
        rex: String,
        state_dir: PathBuf,
        terminal: Terminal,
        host_id: String,
        is_local_pane: bool,
    ) -> Self {
        let existing = load_stored(&state_dir, terminal);
        Self {
            token: PaneResumeToken::from_secret(token),
            rex,
            state_dir,
            terminal,
            host_id,
            is_local_pane,
            candidate: Vec::new(),
            escape: false,
            in_osc: false,
            last: None,
            verified: false,
            stored: existing,
            decision: ResumeDecision::None,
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
        let accepted = match parse_osc_7577(&self.candidate) {
            Ok(report) => authorize_accept(&report, &self.token, now, self.last, |p| p == pid).ok(),
            Err(_) => self.verify_rex(pid, now),
        };
        let Some(accepted) = accepted else {
            return;
        };
        let ts = match &accepted {
            AcceptedResumeReport::Set { ts, .. } | AcceptedResumeReport::Clear { ts, .. } => *ts,
        };
        if self.last.is_some_and(|prev| ts <= prev) {
            return;
        }
        match authorize_store(accepted, &self.host_id, self.is_local_pane) {
            Ok(StoreDecision::Store(record)) => {
                self.last = Some(ts);
                self.verified = true;
                save_stored(&self.state_dir, self.terminal, &record);
                self.stored = Some(record);
            }
            Ok(StoreDecision::Clear) => {
                self.last = Some(ts);
                self.verified = false;
                remove_stored(&self.state_dir, self.terminal);
                self.stored = None;
            }
            Err(_) => {}
        }
    }

    fn verify_rex(&self, pid: u32, now: u64) -> Option<AcceptedResumeReport> {
        let raw = self
            .candidate
            .strip_prefix(b"7577;")
            .and_then(|b| std::str::from_utf8(b).ok())?;
        let (body, tag) = raw.rsplit_once(":mac=")?;
        if tag.len() != 64
            || !tag
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let mut mac = Sha256::new();
        mac.update(body);
        mac.update(b":");
        mac.update(self.rex.as_bytes());
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut expected = [0; 64];
        for (pair, byte) in expected
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(mac.finalize())
        {
            pair[0] = HEX[usize::from(byte >> 4)];
            pair[1] = HEX[usize::from(byte & 15)];
        }
        if !bool::from(expected.as_slice().ct_eq(tag.as_bytes())) {
            return None;
        }

        let mut fields = std::collections::BTreeMap::new();
        for field in body.split(':') {
            let (key, value) = field.split_once('=')?;
            if key.is_empty()
                || !key.bytes().all(|b| b.is_ascii_lowercase())
                || key == "mac"
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b))
                || fields.insert(key, value).is_some()
            {
                return None;
            }
        }
        let timestamp = fields
            .get("time")
            .and_then(|time| time.parse::<u64>().ok())?;
        if fields.get("pid").and_then(|id| id.parse::<u32>().ok()) != Some(pid)
            || self.last.is_some_and(|prev| timestamp <= prev)
            || now.abs_diff(timestamp) > 60
        {
            return None;
        }
        if fields.get("need").is_some_and(|need| {
            need.split(',').any(|key| {
                !matches!(
                    key,
                    "pid" | "time" | "mac" | "argv" | "clear" | "cwd" | "need"
                )
            })
        }) {
            return None;
        }
        let cwd = match fields.get("cwd") {
            Some(encoded) => {
                let decoded = decode(encoded)?;
                if !Path::new(&decoded).is_absolute() {
                    return None;
                }
                Some(decoded)
            }
            None => None,
        };
        match (fields.get("clear"), fields.get("argv")) {
            (Some(&"1"), None) => Some(AcceptedResumeReport::Clear { pid, ts: timestamp }),
            (None, Some(argv_raw)) => {
                let mut argv = Vec::new();
                for part in argv_raw.split(',') {
                    argv.push(decode(part)?);
                }
                let program = argv.first()?;
                if program.is_empty()
                    || program.starts_with('-')
                    || (program.contains(['/', '\\', ':']) && !Path::new(program).is_absolute())
                {
                    return None;
                }
                Some(AcceptedResumeReport::Set {
                    argv,
                    cwd,
                    pid,
                    ts: timestamp,
                })
            }
            _ => None,
        }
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
