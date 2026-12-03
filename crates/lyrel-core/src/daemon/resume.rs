//! Daemon-side OSC 7577 program resume sniffer, disk persistence, and restore
//! execution planning.
//!
//! Security invariants:
//! - [`ResumeSniffer`] lifts and strips all `\x1b]7577;...` sequences from PTY
//!   output *before* the bytes reach the replay ring, scrollback snapshots, or
//!   broadcast `DaemonMsg::Output` frames.
//! - Per-pane resume tokens live only in live `PaneState` memory and are never
//!   written to disk or broadcast.
//! - [`save`] persists only the token-free [`StoredResumeRecord`] atomically.
//! - [`prepare_restore_execution`] re-reads `resume-rules.toml` at restore time
//!   and persists `attempted = true` before launching so crashing programs can
//!   never loop.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use lyrel_protocol::core::program_resume::{
    AuthorizedResumeExec, MAX_OSC_7577_PAYLOAD, RESUME_RULES_FILENAME, ResumeRefusal,
    ResumeTrustConfig, StoredResumeRecord, authorize_execute,
};

/// One segment produced by [`ResumeSniffer::sniff`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResumeSegment {
    Output(Vec<u8>),
    Report(Vec<u8>),
}

/// Zero-copy fast path when a PTY read contains no OSC 7577 sequence.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResumeSniffed<'a> {
    Plain(&'a [u8]),
    Segments(Vec<ResumeSegment>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SniffState {
    Ground,
    /// Saw `\x1b` while in Ground; holding it until we know whether `[` / `]` follows.
    Esc,
    /// Saw `\x1b]` and matching the `7577;` prefix (stores how many prefix bytes matched).
    Prefix(usize),
    /// Inside an OSC 7577 payload; collecting until BEL (`\x07`) or ST (`\x1b\\`).
    Payload,
    /// Inside an OSC 7577 payload and just saw `\x1b`; `\` finishes it.
    PayloadEsc,
    /// Oversized OSC 7577 payload; discarding until BEL or ST so it never leaks to output.
    Discard,
    /// Inside oversized OSC 7577 payload and just saw `\x1b`.
    DiscardEsc,
}

const OSC_PREFIX: &[u8] = b"7577;";

/// Single-pass PTY stream filter that lifts and strips OSC 7577 sequences.
pub(crate) struct ResumeSniffer {
    state: SniffState,
    buf: Vec<u8>,
}

impl Default for ResumeSniffer {
    fn default() -> Self {
        Self::new()
    }
}

impl ResumeSniffer {
    pub(crate) fn new() -> Self {
        Self {
            state: SniffState::Ground,
            buf: Vec::new(),
        }
    }

    /// Filter `bytes`, returning `Plain(bytes)` with zero allocation whenever
    /// no ESC is present and no OSC 7577 sequence is in progress.
    pub(crate) fn sniff<'a>(&mut self, bytes: &'a [u8]) -> ResumeSniffed<'a> {
        if self.state == SniffState::Ground && memchr::memchr(0x1b, bytes).is_none() {
            return ResumeSniffed::Plain(bytes);
        }

        let mut segments: Vec<ResumeSegment> = Vec::new();
        let mut out: Vec<u8> = Vec::new();
        let mut i = 0;

        while i < bytes.len() {
            match self.state {
                SniffState::Ground => {
                    if let Some(off) = memchr::memchr(0x1b, &bytes[i..]) {
                        out.extend_from_slice(&bytes[i..i + off]);
                        self.state = SniffState::Esc;
                        i += off + 1;
                    } else {
                        out.extend_from_slice(&bytes[i..]);
                        break;
                    }
                }
                SniffState::Esc => {
                    let b = bytes[i];
                    i += 1;
                    if b == b']' {
                        self.state = SniffState::Prefix(0);
                    } else if b == 0x1b {
                        out.push(0x1b);
                    } else {
                        out.push(0x1b);
                        out.push(b);
                        self.state = SniffState::Ground;
                    }
                }
                SniffState::Prefix(matched) => {
                    let b = bytes[i];
                    i += 1;
                    if b == OSC_PREFIX[matched] {
                        let next = matched + 1;
                        if next == OSC_PREFIX.len() {
                            if !out.is_empty() {
                                segments.push(ResumeSegment::Output(std::mem::take(&mut out)));
                            }
                            self.buf.clear();
                            self.buf.extend_from_slice(OSC_PREFIX);
                            self.state = SniffState::Payload;
                        } else {
                            self.state = SniffState::Prefix(next);
                        }
                    } else {
                        // Not OSC 7577 — replay the buffered `\x1b]` + matched prefix verbatim.
                        out.extend_from_slice(b"\x1b]");
                        out.extend_from_slice(&OSC_PREFIX[..matched]);
                        if b == 0x1b {
                            self.state = SniffState::Esc;
                        } else {
                            out.push(b);
                            self.state = SniffState::Ground;
                        }
                    }
                }
                SniffState::Payload => {
                    let b = bytes[i];
                    i += 1;
                    if b == 0x07 {
                        let report = std::mem::take(&mut self.buf);
                        segments.push(ResumeSegment::Report(report));
                        self.state = SniffState::Ground;
                    } else if b == 0x1b {
                        self.state = SniffState::PayloadEsc;
                    } else if self.buf.len() >= MAX_OSC_7577_PAYLOAD {
                        self.buf.clear();
                        self.state = SniffState::Discard;
                    } else {
                        self.buf.push(b);
                    }
                }
                SniffState::PayloadEsc => {
                    let b = bytes[i];
                    i += 1;
                    if b == b'\\' {
                        let report = std::mem::take(&mut self.buf);
                        segments.push(ResumeSegment::Report(report));
                        self.state = SniffState::Ground;
                    } else if b == 0x1b {
                        // Stay in PayloadEsc; drop malformed ESC inside payload.
                    } else {
                        // Interrupted OSC 7577: discard silently rather than leaking secrets.
                        self.buf.clear();
                        self.state = SniffState::Ground;
                    }
                }
                SniffState::Discard => {
                    if let Some(off) = memchr::memchr2(0x07, 0x1b, &bytes[i..]) {
                        let hit = bytes[i + off];
                        i += off + 1;
                        self.state = if hit == 0x07 {
                            SniffState::Ground
                        } else {
                            SniffState::DiscardEsc
                        };
                    } else {
                        break;
                    }
                }
                SniffState::DiscardEsc => {
                    let b = bytes[i];
                    i += 1;
                    if b == b'\\' {
                        self.state = SniffState::Ground;
                    } else if b != 0x1b {
                        self.state = SniffState::Discard;
                    }
                }
            }
        }

        if !out.is_empty() {
            segments.push(ResumeSegment::Output(out));
        }

        // If nothing was lifted and we are back in Ground with a single identical output,
        // return Plain to preserve zero-copy downstream paths when possible.
        if segments.len() == 1
            && self.state == SniffState::Ground
            && let ResumeSegment::Output(ref o) = segments[0]
            && o.as_slice() == bytes
        {
            return ResumeSniffed::Plain(bytes);
        }

        ResumeSniffed::Segments(segments)
    }
}

/// Host identifier for records owned by this daemon.
pub(crate) fn local_host_id() -> &'static str {
    "local"
}

fn dir() -> Option<PathBuf> {
    crate::core::config::config_path("resume")
}

fn path_for(pane_id: u64) -> Option<PathBuf> {
    Some(dir()?.join(format!("{pane_id}.json")))
}

/// Atomically persist a token-free resume record for `pane_id`.
pub(crate) fn save(pane_id: u64, record: &StoredResumeRecord) -> io::Result<()> {
    let Some(path) = path_for(pane_id) else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "config directory is unavailable",
        ));
    };
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("resume record path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec_pretty(record).map_err(io::Error::other)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    io::Write::write_all(&mut temp, &bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

/// Load a persisted resume record for `pane_id`, if one exists and parses cleanly.
pub(crate) fn load(pane_id: u64) -> Option<StoredResumeRecord> {
    let path = path_for(pane_id)?;
    let bytes = std::fs::read(&path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Remove the persisted resume record for `pane_id`, if present.
pub(crate) fn forget(pane_id: u64) {
    if let Some(path) = path_for(pane_id) {
        let _ = std::fs::remove_file(path);
    }
}

/// Remove orphaned resume records whose pane IDs are no longer restorable.
pub(crate) fn sweep(keep: &HashSet<u64>) {
    let Some(dir) = dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(pane_id) = stem.parse::<u64>() else {
            continue;
        };
        if !keep.contains(&pane_id) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Load and parse declarative TOML trust rules from `<config_dir>/resume-rules.toml`.
pub(crate) fn load_trust_rules() -> Result<ResumeTrustConfig, ResumeRefusal> {
    let Some(path) = crate::core::config::config_path(RESUME_RULES_FILENAME) else {
        return Err(ResumeRefusal::NoTrustRules);
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ResumeRefusal::NoTrustRules),
        Err(e) => {
            return Err(ResumeRefusal::IncompleteConfig(format!(
                "could not read {}: {e}",
                path.display()
            )));
        }
    };
    ResumeTrustConfig::parse_toml(&text)
}

/// Outcome of Stage 3 restore evaluation before spawning the replacement pane.
#[derive(Debug)]
pub(crate) enum RestoreResumePlan {
    /// No stored resume record exists for the predecessor pane; spawn a normal shell.
    NormalShell,
    /// A stored resume record passed trust-rule evaluation and was marked attempted.
    Execute(AuthorizedResumeExec),
    /// A stored resume record was refused; fall back to a shell and explain why.
    FallbackWithReason(String),
}

/// Re-evaluate trust rules for `predecessor_pane_id` at restore time and enforce
/// the one-shot auto-attempt invariant before launching.
pub(crate) fn prepare_restore_execution(
    predecessor_pane_id: u64,
    fallback_cwd: Option<&Path>,
) -> RestoreResumePlan {
    let Some(record) = load(predecessor_pane_id) else {
        return RestoreResumePlan::NormalShell;
    };
    let rules = load_trust_rules();
    let decision = authorize_execute(
        &record,
        rules.as_ref(),
        local_host_id(),
        fallback_cwd,
        |dir| dir.is_dir(),
    );
    match decision {
        Ok(exec) => {
            // Persist `attempted = true` BEFORE launching so a crashing or
            // killed resumed program can never loop on subsequent restarts.
            let mut marked = record;
            marked.attempted = true;
            if let Err(err) = save(predecessor_pane_id, &marked) {
                log::warn!(
                    "could not mark resume record for pane {predecessor_pane_id} as attempted: {err}"
                );
                return RestoreResumePlan::FallbackWithReason(format!(
                    "could not persist one-shot resume guard: {err}"
                ));
            }
            RestoreResumePlan::Execute(exec)
        }
        Err(refusal) => {
            log::info!(
                "refused program resume for predecessor pane {predecessor_pane_id}: {refusal}"
            );
            RestoreResumePlan::FallbackWithReason(refusal.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffer_strips_osc_7577_and_preserves_surrounding_and_other_osc_bytes() {
        let mut sniffer = ResumeSniffer::new();
        let input = b"before\x1b]0;title\x07mid\x1b]7577;{\"op\":\"clear\",\"pid\":1,\"ts\":2,\"mac\":\"aa\"}\x07after";
        let ResumeSniffed::Segments(segs) = sniffer.sniff(input) else {
            panic!("expected lifted segments");
        };
        let mut output = Vec::new();
        let mut reports = Vec::new();
        for seg in segs {
            match seg {
                ResumeSegment::Output(b) => output.extend_from_slice(&b),
                ResumeSegment::Report(r) => reports.push(r),
            }
        }
        assert_eq!(output, b"before\x1b]0;title\x07midafter");
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0],
            b"7577;{\"op\":\"clear\",\"pid\":1,\"ts\":2,\"mac\":\"aa\"}"
        );
    }

    #[test]
    fn sniffer_handles_split_chunks_and_st_terminator() {
        let mut sniffer = ResumeSniffer::new();
        let chunks: &[&[u8]] = &[
            b"hi\x1b",
            b"]75",
            b"77;{\"op\":\"clear\"}",
            b"\x1b",
            b"\\ok",
        ];
        let mut output = Vec::new();
        let mut reports = Vec::new();
        for chunk in chunks {
            match sniffer.sniff(chunk) {
                ResumeSniffed::Plain(b) => output.extend_from_slice(b),
                ResumeSniffed::Segments(segs) => {
                    for seg in segs {
                        match seg {
                            ResumeSegment::Output(b) => output.extend_from_slice(&b),
                            ResumeSegment::Report(r) => reports.push(r),
                        }
                    }
                }
            }
        }
        assert_eq!(output, b"hiok");
        assert_eq!(reports, vec![b"7577;{\"op\":\"clear\"}".to_vec()]);
    }

    #[test]
    fn sniffer_fast_path_is_zero_copy_plain_for_normal_output() {
        let mut sniffer = ResumeSniffer::new();
        let plain = b"hello world\r\n";
        assert_eq!(sniffer.sniff(plain), ResumeSniffed::Plain(plain));
    }
}
