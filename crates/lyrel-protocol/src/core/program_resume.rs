//! OSC 7577 program resume protocol, per-pane token/MAC authentication,
//! declarative TOML trust rules, and diagnostic redaction.
//!
//! This module is GPUI-free and pure value/policy logic so `lyrel-protocol`,
//! `lyrel-core`, `lyrel-server`, and `lyrel-cli` share one authoritative
//! contract without pulling PTY or Tokio dependencies into the protocol crate.
//!
//! Security model:
//! - The daemon mints a per-pane random secret token (`LYREL_RESUME_TOKEN`) and
//!   never persists it to disk or broadcasts it over `ControlEvent` / `DaemonMsg`.
//! - Accepting an OSC 7577 report, storing it on disk, and executing it at
//!   restore time are three independently authorized steps:
//!   1. [`authorize_accept`]: validates framing, constant-time HMAC-SHA256 over
//!      length-prefixed fields (binding `argv` boundaries), owning PID, and
//!      timestamp freshness/monotonicity.
//!   2. [`authorize_store`]: validates pane locality and path invariants, and
//!      strips the secret token and MAC before producing a [`StoredResumeRecord`].
//!   3. [`authorize_execute`]: enforces one-shot auto-attempt, re-evaluates the
//!      current TOML trust rules at restore time, checks allowed directories,
//!      excluded subcommands, and per-argument keep/drop/refuse rules, and
//!      never strips sandbox wrappers.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use hmac::{Hmac, KeyInit, Mac};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Environment variable carrying the per-pane OSC 7577 MAC secret.
pub const LYREL_RESUME_TOKEN_ENV: &str = "LYREL_RESUME_TOKEN";

/// OSC numeric identifier for program resume reports.
pub const OSC_7577_ID: &[u8] = b"7577";

/// Declarative TOML trust rules filename inside the Lyrel config directory.
pub const RESUME_RULES_FILENAME: &str = "resume-rules.toml";

/// Maximum accepted byte length for a single OSC 7577 payload.
pub const MAX_OSC_7577_PAYLOAD: usize = 8192;

/// Maximum number of `argv` elements in a resume report.
pub const MAX_ARGV_LEN: usize = 128;

/// Maximum byte length of any single `argv` element or `cwd`.
pub const MAX_ARG_BYTES: usize = 4096;

/// Allowed wall-clock skew between report timestamp and daemon clock (seconds).
pub const MAX_TIMESTAMP_SKEW_SECS: u64 = 300;

const MAC_DOMAIN_SEP: &[u8] = b"lyrel-osc-7577-v1\0";

/// Known sandbox / environment wrappers whose prefix is traversed when
/// matching the target program and NEVER stripped from the executed `argv`.
const BUILTIN_SANDBOX_WRAPPERS: &[&str] = &[
    "bwrap",
    "sandbox-exec",
    "firejail",
    "nsjail",
    "systemd-run",
    "flatpak-spawn",
    "env",
];

/// Built-in flag substrings treated as sensitive during diagnostic redaction.
const SENSITIVE_FLAG_HINTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "api-key",
    "apikey",
    "api_key",
    "auth",
    "bearer",
    "credential",
    "private-key",
    "private_key",
];

/// Per-pane secret token used to authenticate OSC 7577 reports.
///
/// Intentionally does not implement `Serialize` or `Display`, and its `Debug`
/// implementation always prints `[REDACTED]` so it cannot leak into logs,
/// diagnostics, or broadcast events.
#[derive(Clone, PartialEq, Eq)]
pub struct PaneResumeToken {
    secret: String,
}

impl fmt::Debug for PaneResumeToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PaneResumeToken(\"[REDACTED]\")")
    }
}

impl PaneResumeToken {
    /// Generate a fresh per-pane random token backed by OS CSPRNG (via UUID v4).
    pub fn new_random() -> Self {
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let mut secret = String::with_capacity(64);
        for byte in a.as_bytes().iter().chain(b.as_bytes().iter()) {
            use fmt::Write as _;
            let _ = write!(&mut secret, "{byte:02x}");
        }
        Self { secret }
    }

    /// Construct a token from an explicit secret string (primarily for producers
    /// reading `LYREL_RESUME_TOKEN` and deterministic tests).
    pub fn from_secret(secret: impl Into<String>) -> Self {
        Self {
            secret: secret.into(),
        }
    }

    /// Raw secret value for injecting into the pane environment or signing.
    pub fn as_str(&self) -> &str {
        &self.secret
    }

    /// Compute the canonical lowercase hex HMAC-SHA256 for a `set` report.
    pub fn sign_set(&self, pid: u32, ts: u64, cwd: Option<&str>, argv: &[String]) -> String {
        let mac = self.compute_mac(ResumeOp::Set, pid, ts, cwd, argv);
        encode_hex(&mac)
    }

    /// Compute the canonical lowercase hex HMAC-SHA256 for a `clear` report.
    pub fn sign_clear(&self, pid: u32, ts: u64) -> String {
        let mac = self.compute_mac(ResumeOp::Clear, pid, ts, None, &[]);
        encode_hex(&mac)
    }

    /// Constant-time verification of a hex-encoded HMAC-SHA256 tag.
    pub fn verify_mac(
        &self,
        op: ResumeOp,
        pid: u32,
        ts: u64,
        cwd: Option<&str>,
        argv: &[String],
        mac_hex: &str,
    ) -> bool {
        let Some(expected) = decode_hex(mac_hex) else {
            return false;
        };
        if expected.len() != 32 {
            return false;
        }
        let Ok(mut mac) = HmacSha256::new_from_slice(self.secret.as_bytes()) else {
            return false;
        };
        feed_canonical_mac_input(&mut mac, op, pid, ts, cwd, argv);
        mac.verify_slice(&expected).is_ok()
    }

    fn compute_mac(
        &self,
        op: ResumeOp,
        pid: u32,
        ts: u64,
        cwd: Option<&str>,
        argv: &[String],
    ) -> [u8; 32] {
        let mut mac = HmacSha256::new_from_slice(self.secret.as_bytes())
            .expect("HMAC-SHA256 accepts any key length");
        feed_canonical_mac_input(&mut mac, op, pid, ts, cwd, argv);
        let bytes = mac.finalize().into_bytes();
        let mut out = [0u8; 32];
        out.copy_from_slice(&bytes);
        out
    }
}

fn feed_canonical_mac_input(
    mac: &mut HmacSha256,
    op: ResumeOp,
    pid: u32,
    ts: u64,
    cwd: Option<&str>,
    argv: &[String],
) {
    mac.update(MAC_DOMAIN_SEP);
    mac.update(match op {
        ResumeOp::Set => b"set\0".as_slice(),
        ResumeOp::Clear => b"clear\0".as_slice(),
    });
    mac.update(&pid.to_be_bytes());
    mac.update(&ts.to_be_bytes());
    match cwd {
        Some(dir) => {
            mac.update(&[1]);
            mac.update(&(dir.len() as u32).to_be_bytes());
            mac.update(dir.as_bytes());
        }
        None => {
            mac.update(&[0]);
        }
    }
    mac.update(&(argv.len() as u32).to_be_bytes());
    for arg in argv {
        mac.update(&(arg.len() as u32).to_be_bytes());
        mac.update(arg.as_bytes());
    }
}

/// Operation encoded in an OSC 7577 report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResumeOp {
    Set,
    Clear,
}

#[derive(Deserialize)]
struct WireOsc7577 {
    #[serde(default = "default_wire_version")]
    v: u32,
    #[serde(default)]
    op: Option<ResumeOp>,
    #[serde(default)]
    argv: Option<Vec<String>>,
    #[serde(default)]
    cwd: Option<String>,
    pid: u32,
    ts: u64,
    mac: String,
}

fn default_wire_version() -> u32 {
    1
}

/// A parsed (but not yet MAC/PID/timestamp-authorized) OSC 7577 report.
#[derive(Clone, PartialEq, Eq)]
pub struct RawOsc7577Report {
    pub op: ResumeOp,
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub pid: u32,
    pub ts: u64,
    pub mac: String,
}

impl fmt::Debug for RawOsc7577Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawOsc7577Report")
            .field("op", &self.op)
            .field("argv", &redact_argv(&self.argv, &[], None))
            .field("cwd", &self.cwd)
            .field("pid", &self.pid)
            .field("ts", &self.ts)
            .field("mac", &"[REDACTED]")
            .finish()
    }
}

/// Why an OSC 7577 report was rejected during parsing, accept, or store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeRejectReason {
    PayloadTooLarge,
    MalformedPayload(String),
    UnsupportedVersion(u32),
    MissingArgv,
    InvalidArgv(String),
    InvalidCwd(String),
    InvalidPid,
    PidNotOwned { reported_pid: u32 },
    TimestampOutOfWindow { reported_ts: u64, now_ts: u64 },
    StaleTimestamp { reported_ts: u64, last_ts: u64 },
    InvalidMac,
    RemotePaneNotOwned,
}

impl fmt::Display for ResumeRejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLarge => f.write_str("OSC 7577 payload exceeds maximum size"),
            Self::MalformedPayload(detail) => write!(f, "malformed OSC 7577 payload: {detail}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported OSC 7577 version: {v}"),
            Self::MissingArgv => f.write_str("OSC 7577 set report requires non-empty argv"),
            Self::InvalidArgv(detail) => write!(f, "invalid argv in OSC 7577 report: {detail}"),
            Self::InvalidCwd(detail) => write!(f, "invalid cwd in OSC 7577 report: {detail}"),
            Self::InvalidPid => f.write_str("OSC 7577 report has invalid pid 0"),
            Self::PidNotOwned { reported_pid } => {
                write!(
                    f,
                    "reported pid {reported_pid} does not belong to this pane"
                )
            }
            Self::TimestampOutOfWindow {
                reported_ts,
                now_ts,
            } => write!(
                f,
                "report timestamp {reported_ts} is outside allowed skew of {now_ts}"
            ),
            Self::StaleTimestamp {
                reported_ts,
                last_ts,
            } => write!(
                f,
                "report timestamp {reported_ts} is older than last accepted timestamp {last_ts}"
            ),
            Self::InvalidMac => f.write_str("invalid resume token or MAC"),
            Self::RemotePaneNotOwned => {
                f.write_str("cannot store local resume record for a remote or nested SSH pane")
            }
        }
    }
}

/// Format a signed OSC 7577 `set` sequence (`\x1b]7577;{...}\x07`).
pub fn format_osc_7577_set(
    token: &PaneResumeToken,
    pid: u32,
    ts: u64,
    cwd: Option<&str>,
    argv: &[String],
) -> String {
    let mac = token.sign_set(pid, ts, cwd, argv);
    let body = serde_json::json!({
        "v": 1,
        "op": "set",
        "argv": argv,
        "cwd": cwd,
        "pid": pid,
        "ts": ts,
        "mac": mac,
    });
    format!("\x1b]7577;{body}\x07")
}

/// Format a signed OSC 7577 `clear` sequence (`\x1b]7577;{...}\x07`).
///
/// Clear records deliberately omit `argv`.
pub fn format_osc_7577_clear(token: &PaneResumeToken, pid: u32, ts: u64) -> String {
    let mac = token.sign_clear(pid, ts);
    let body = serde_json::json!({
        "v": 1,
        "op": "clear",
        "pid": pid,
        "ts": ts,
        "mac": mac,
    });
    format!("\x1b]7577;{body}\x07")
}

/// Parse an OSC 7577 payload (including the leading `7577;` prefix).
pub fn parse_osc_7577(payload: &[u8]) -> Result<RawOsc7577Report, ResumeRejectReason> {
    if payload.len() > MAX_OSC_7577_PAYLOAD {
        return Err(ResumeRejectReason::PayloadTooLarge);
    }
    let body = payload
        .strip_prefix(b"7577;")
        .ok_or_else(|| ResumeRejectReason::MalformedPayload("missing 7577; prefix".into()))?;
    let text = std::str::from_utf8(body)
        .map_err(|_| ResumeRejectReason::MalformedPayload("payload is not valid UTF-8".into()))?;
    let wire: WireOsc7577 = serde_json::from_str(text)
        .map_err(|e| ResumeRejectReason::MalformedPayload(e.to_string()))?;
    if wire.v != 1 {
        return Err(ResumeRejectReason::UnsupportedVersion(wire.v));
    }
    if wire.pid == 0 {
        return Err(ResumeRejectReason::InvalidPid);
    }
    let op = match (wire.op, wire.argv.as_ref()) {
        (Some(op), _) => op,
        (None, Some(_)) => ResumeOp::Set,
        (None, None) => {
            return Err(ResumeRejectReason::MalformedPayload(
                "missing op field".into(),
            ));
        }
    };
    let argv = match op {
        ResumeOp::Set => {
            let args = wire.argv.ok_or(ResumeRejectReason::MissingArgv)?;
            if args.is_empty() {
                return Err(ResumeRejectReason::MissingArgv);
            }
            if args.len() > MAX_ARGV_LEN {
                return Err(ResumeRejectReason::InvalidArgv(format!(
                    "too many arguments (max {MAX_ARGV_LEN})"
                )));
            }
            if args[0].trim().is_empty() {
                return Err(ResumeRejectReason::InvalidArgv(
                    "argv[0] must be non-empty".into(),
                ));
            }
            for arg in &args {
                if arg.len() > MAX_ARG_BYTES {
                    return Err(ResumeRejectReason::InvalidArgv(format!(
                        "argument exceeds {MAX_ARG_BYTES} bytes"
                    )));
                }
                if arg.contains('\0') {
                    return Err(ResumeRejectReason::InvalidArgv(
                        "argument contains NUL byte".into(),
                    ));
                }
            }
            args
        }
        ResumeOp::Clear => {
            if let Some(args) = wire.argv
                && !args.is_empty()
            {
                return Err(ResumeRejectReason::InvalidArgv(
                    "clear report must not carry non-empty argv".into(),
                ));
            }
            Vec::new()
        }
    };
    if let Some(cwd) = &wire.cwd {
        if cwd.is_empty() || cwd.len() > MAX_ARG_BYTES || cwd.contains('\0') {
            return Err(ResumeRejectReason::InvalidCwd(
                "cwd is empty, too long, or contains NUL".into(),
            ));
        }
    }
    Ok(RawOsc7577Report {
        op,
        argv,
        cwd: wire.cwd,
        pid: wire.pid,
        ts: wire.ts,
        mac: wire.mac,
    })
}

/// Output of Stage 1 ([`authorize_accept`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcceptedResumeReport {
    Set {
        argv: Vec<String>,
        cwd: Option<String>,
        pid: u32,
        ts: u64,
    },
    Clear {
        pid: u32,
        ts: u64,
    },
}

/// Stage 1: Independently authorize accepting an OSC 7577 report.
///
/// Validates owning PID, timestamp freshness and monotonicity, and constant-time
/// HMAC-SHA256 over the length-prefixed payload.
pub fn authorize_accept(
    raw: &RawOsc7577Report,
    token: &PaneResumeToken,
    now_unix_secs: u64,
    last_accepted_ts: Option<u64>,
    pid_owned: impl FnOnce(u32) -> bool,
) -> Result<AcceptedResumeReport, ResumeRejectReason> {
    if raw.pid == 0 {
        return Err(ResumeRejectReason::InvalidPid);
    }
    if raw.ts.abs_diff(now_unix_secs) > MAX_TIMESTAMP_SKEW_SECS {
        return Err(ResumeRejectReason::TimestampOutOfWindow {
            reported_ts: raw.ts,
            now_ts: now_unix_secs,
        });
    }
    if let Some(last_ts) = last_accepted_ts
        && raw.ts < last_ts
    {
        return Err(ResumeRejectReason::StaleTimestamp {
            reported_ts: raw.ts,
            last_ts,
        });
    }
    if !token.verify_mac(
        raw.op,
        raw.pid,
        raw.ts,
        raw.cwd.as_deref(),
        &raw.argv,
        &raw.mac,
    ) {
        return Err(ResumeRejectReason::InvalidMac);
    }
    if !pid_owned(raw.pid) {
        return Err(ResumeRejectReason::PidNotOwned {
            reported_pid: raw.pid,
        });
    }
    match raw.op {
        ResumeOp::Set => Ok(AcceptedResumeReport::Set {
            argv: raw.argv.clone(),
            cwd: raw.cwd.clone(),
            pid: raw.pid,
            ts: raw.ts,
        }),
        ResumeOp::Clear => Ok(AcceptedResumeReport::Clear {
            pid: raw.pid,
            ts: raw.ts,
        }),
    }
}

/// Persisted resume record for a pane.
///
/// Never stores the per-pane resume token or MAC. `attempted` enforces the
/// one-shot auto-attempt invariant across restarts.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredResumeRecord {
    pub version: u32,
    pub host: String,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub owning_pid: u32,
    pub reported_ts: u64,
    #[serde(default)]
    pub attempted: bool,
}

impl fmt::Debug for StoredResumeRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredResumeRecord")
            .field("version", &self.version)
            .field("host", &self.host)
            .field("argv", &redact_argv(&self.argv, &[], None))
            .field("cwd", &self.cwd)
            .field("owning_pid", &self.owning_pid)
            .field("reported_ts", &self.reported_ts)
            .field("attempted", &self.attempted)
            .finish()
    }
}

/// Output of Stage 2 ([`authorize_store`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreDecision {
    Store(StoredResumeRecord),
    Clear,
}

/// Stage 2: Independently authorize persisting an accepted resume report.
pub fn authorize_store(
    accepted: AcceptedResumeReport,
    host_id: &str,
    is_local_pane: bool,
) -> Result<StoreDecision, ResumeRejectReason> {
    if !is_local_pane {
        return Err(ResumeRejectReason::RemotePaneNotOwned);
    }
    match accepted {
        AcceptedResumeReport::Clear { .. } => Ok(StoreDecision::Clear),
        AcceptedResumeReport::Set { argv, cwd, pid, ts } => {
            if argv.is_empty() || argv[0].trim().is_empty() {
                return Err(ResumeRejectReason::MissingArgv);
            }
            if let Some(dir) = &cwd
                && !is_absolute_path_str(dir)
            {
                return Err(ResumeRejectReason::InvalidCwd(
                    "cwd must be an absolute path".into(),
                ));
            }
            Ok(StoreDecision::Store(StoredResumeRecord {
                version: 1,
                host: host_id.to_owned(),
                argv,
                cwd,
                owning_pid: pid,
                reported_ts: ts,
                attempted: false,
            }))
        }
    }
}

/// Per-argument action in a declarative TOML trust rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgAction {
    Keep,
    Drop,
    Refuse,
}

/// One per-argument policy entry under `[[rule.args]]`.
#[derive(Clone, Debug)]
pub struct ArgRule {
    pub flag: Option<String>,
    pub pattern: Option<Regex>,
    pub action: ArgAction,
    pub takes_value: bool,
    pub sensitive: bool,
}

/// One declarative trust rule under `[[rule]]` in `resume-rules.toml`.
#[derive(Clone, Debug)]
pub struct ResumeTrustRule {
    pub program: String,
    pub allowed_dirs: Vec<String>,
    pub excluded_subcommands: Vec<String>,
    pub sandbox_wrappers: Vec<String>,
    pub default_arg_action: ArgAction,
    pub args: Vec<ArgRule>,
}

/// Parsed declarative TOML trust rules configuration.
#[derive(Clone, Debug)]
pub struct ResumeTrustConfig {
    pub version: u32,
    pub rules: Vec<ResumeTrustRule>,
}

/// Why a stored resume record was refused at restore time (Stage 3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeRefusal {
    AlreadyAttempted,
    HostMismatch { expected: String, actual: String },
    NoTrustRules,
    IncompleteConfig(String),
    MissingDirectory(String),
    UntrustedProgram(String),
    DirectoryNotAllowed { program: String, dir: String },
    ExcludedSubcommand { program: String, subcommand: String },
    RefusedArgument { program: String, arg: String },
    LaunchFailed { program: String, reason: String },
}

impl fmt::Display for ResumeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyAttempted => {
                f.write_str("resume record was already attempted once; refusing to loop")
            }
            Self::HostMismatch { expected, actual } => write!(
                f,
                "resume record belongs to host '{expected}', not current host '{actual}'"
            ),
            Self::NoTrustRules => {
                write!(
                    f,
                    "no resume trust rules configured ({RESUME_RULES_FILENAME} not found)"
                )
            }
            Self::IncompleteConfig(detail) => {
                write!(f, "incomplete resume trust config: {detail}")
            }
            Self::MissingDirectory(dir) => {
                write!(f, "resume target directory does not exist: {dir}")
            }
            Self::UntrustedProgram(program) => {
                write!(
                    f,
                    "program '{program}' is not permitted by resume trust rules"
                )
            }
            Self::DirectoryNotAllowed { program, dir } => write!(
                f,
                "directory '{dir}' is not allowed for program '{program}' by resume trust rules"
            ),
            Self::ExcludedSubcommand {
                program,
                subcommand,
            } => write!(
                f,
                "subcommand '{subcommand}' is excluded for program '{program}' by resume trust rules"
            ),
            Self::RefusedArgument { program, arg } => write!(
                f,
                "argument '{arg}' is refused for program '{program}' by resume trust rules"
            ),
            Self::LaunchFailed { program, reason } => {
                write!(f, "failed to launch resumed program '{program}': {reason}")
            }
        }
    }
}

impl ResumeTrustConfig {
    /// Parse declarative TOML trust rules from `resume-rules.toml`.
    ///
    /// Fails closed with [`ResumeRefusal::IncompleteConfig`] on syntax errors,
    /// missing version, missing required rule fields, or invalid actions/regexes.
    pub fn parse_toml(text: &str) -> Result<Self, ResumeRefusal> {
        let doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| ResumeRefusal::IncompleteConfig(format!("invalid TOML syntax: {e}")))?;

        let version = doc
            .get("version")
            .and_then(|item| item.as_integer())
            .ok_or_else(|| {
                ResumeRefusal::IncompleteConfig("missing integer 'version' field".into())
            })?;
        if version != 1 {
            return Err(ResumeRefusal::IncompleteConfig(format!(
                "unsupported trust rules version {version} (expected 1)"
            )));
        }

        let mut rules = Vec::new();
        if let Some(item) = doc.get("rule") {
            let table_array = item.as_array_of_tables().ok_or_else(|| {
                ResumeRefusal::IncompleteConfig("'rule' must be an array of tables [[rule]]".into())
            })?;
            for (idx, table) in table_array.iter().enumerate() {
                rules.push(parse_rule_table(table, idx)?);
            }
        }
        Ok(Self { version: 1, rules })
    }
}

fn parse_rule_table(
    table: &toml_edit::Table,
    idx: usize,
) -> Result<ResumeTrustRule, ResumeRefusal> {
    let program = table
        .get("program")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ResumeRefusal::IncompleteConfig(format!("rule[{idx}] is missing non-empty 'program'"))
        })?
        .to_owned();

    let allowed_dirs = parse_string_array(table, "allowed_dirs", idx, true)?;
    if allowed_dirs.is_empty() {
        return Err(ResumeRefusal::IncompleteConfig(format!(
            "rule[{idx}] ('{program}') requires non-empty 'allowed_dirs'"
        )));
    }
    let excluded_subcommands = parse_string_array(table, "excluded_subcommands", idx, false)?;
    let sandbox_wrappers = parse_string_array(table, "sandbox_wrappers", idx, false)?;

    let default_arg_action = match table.get("default_arg_action") {
        None => ArgAction::Keep,
        Some(item) => {
            let raw = item.as_str().ok_or_else(|| {
                ResumeRefusal::IncompleteConfig(format!(
                    "rule[{idx}] 'default_arg_action' must be a string"
                ))
            })?;
            parse_arg_action(raw).ok_or_else(|| {
                ResumeRefusal::IncompleteConfig(format!(
                    "rule[{idx}] invalid default_arg_action '{raw}' (expected keep|drop|refuse)"
                ))
            })?
        }
    };

    let mut args = Vec::new();
    if let Some(args_item) = table.get("args") {
        let arg_tables = args_item.as_array_of_tables().ok_or_else(|| {
            ResumeRefusal::IncompleteConfig(format!(
                "rule[{idx}] 'args' must be an array of tables [[rule.args]]"
            ))
        })?;
        for (aidx, arg_table) in arg_tables.iter().enumerate() {
            args.push(parse_arg_rule(arg_table, idx, aidx)?);
        }
    }

    Ok(ResumeTrustRule {
        program,
        allowed_dirs,
        excluded_subcommands,
        sandbox_wrappers,
        default_arg_action,
        args,
    })
}

fn parse_string_array(
    table: &toml_edit::Table,
    key: &str,
    rule_idx: usize,
    required: bool,
) -> Result<Vec<String>, ResumeRefusal> {
    let Some(item) = table.get(key) else {
        if required {
            return Err(ResumeRefusal::IncompleteConfig(format!(
                "rule[{rule_idx}] is missing required '{key}'"
            )));
        }
        return Ok(Vec::new());
    };
    let arr = item.as_array().ok_or_else(|| {
        ResumeRefusal::IncompleteConfig(format!("rule[{rule_idx}] '{key}' must be a string array"))
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for elem in arr.iter() {
        let s = elem
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ResumeRefusal::IncompleteConfig(format!(
                    "rule[{rule_idx}] '{key}' elements must be non-empty strings"
                ))
            })?;
        out.push(s.to_owned());
    }
    Ok(out)
}

fn parse_arg_rule(
    table: &toml_edit::Table,
    rule_idx: usize,
    arg_idx: usize,
) -> Result<ArgRule, ResumeRefusal> {
    let flag = match table.get("flag") {
        None => None,
        Some(item) => {
            let s = item
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ResumeRefusal::IncompleteConfig(format!(
                        "rule[{rule_idx}].args[{arg_idx}] 'flag' must be a non-empty string"
                    ))
                })?;
            Some(s.to_owned())
        }
    };
    let pattern = match table.get("pattern") {
        None => None,
        Some(item) => {
            let s = item.as_str().ok_or_else(|| {
                ResumeRefusal::IncompleteConfig(format!(
                    "rule[{rule_idx}].args[{arg_idx}] 'pattern' must be a string"
                ))
            })?;
            let regex = Regex::new(s).map_err(|e| {
                ResumeRefusal::IncompleteConfig(format!(
                    "rule[{rule_idx}].args[{arg_idx}] invalid regex '{s}': {e}"
                ))
            })?;
            Some(regex)
        }
    };
    if flag.is_none() && pattern.is_none() {
        return Err(ResumeRefusal::IncompleteConfig(format!(
            "rule[{rule_idx}].args[{arg_idx}] requires 'flag' or 'pattern'"
        )));
    }
    let action_str = table
        .get("action")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            ResumeRefusal::IncompleteConfig(format!(
                "rule[{rule_idx}].args[{arg_idx}] is missing 'action'"
            ))
        })?;
    let action = parse_arg_action(action_str).ok_or_else(|| {
        ResumeRefusal::IncompleteConfig(format!(
            "rule[{rule_idx}].args[{arg_idx}] invalid action '{action_str}' (expected keep|drop|refuse)"
        ))
    })?;
    let takes_value = match table.get("takes_value") {
        None => false,
        Some(item) => item.as_bool().ok_or_else(|| {
            ResumeRefusal::IncompleteConfig(format!(
                "rule[{rule_idx}].args[{arg_idx}] 'takes_value' must be a boolean"
            ))
        })?,
    };
    let sensitive = match table.get("sensitive") {
        None => false,
        Some(item) => item.as_bool().ok_or_else(|| {
            ResumeRefusal::IncompleteConfig(format!(
                "rule[{rule_idx}].args[{arg_idx}] 'sensitive' must be a boolean"
            ))
        })?,
    };
    Ok(ArgRule {
        flag,
        pattern,
        action,
        takes_value,
        sensitive,
    })
}

fn parse_arg_action(raw: &str) -> Option<ArgAction> {
    match raw {
        "keep" => Some(ArgAction::Keep),
        "drop" => Some(ArgAction::Drop),
        "refuse" => Some(ArgAction::Refuse),
        _ => None,
    }
}

/// Output of Stage 3 ([`authorize_execute`]): exact `argv` (with sandbox
/// wrappers preserved and argument boundaries intact) and verified `cwd`.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorizedResumeExec {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub program: String,
    pub redacted_argv: Vec<String>,
}

impl fmt::Debug for AuthorizedResumeExec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizedResumeExec")
            .field("program", &self.program)
            .field("cwd", &self.cwd)
            .field("argv", &self.redacted_argv)
            .finish()
    }
}

/// Stage 3: Independently authorize executing a stored resume record at restore time.
///
/// Re-evaluates the current TOML trust rules, verifies the target directory exists
/// and is allowed, rejects excluded subcommands, applies per-argument keep/drop/refuse
/// actions, and preserves all sandbox wrappers and argument boundaries.
pub fn authorize_execute(
    record: &StoredResumeRecord,
    config: Result<&ResumeTrustConfig, &ResumeRefusal>,
    current_host: &str,
    fallback_cwd: Option<&Path>,
    dir_exists: impl Fn(&Path) -> bool,
) -> Result<AuthorizedResumeExec, ResumeRefusal> {
    if record.attempted {
        return Err(ResumeRefusal::AlreadyAttempted);
    }
    if record.host != current_host {
        return Err(ResumeRefusal::HostMismatch {
            expected: record.host.clone(),
            actual: current_host.to_owned(),
        });
    }
    let config = match config {
        Ok(cfg) => cfg,
        Err(refusal) => return Err(refusal.clone()),
    };
    if record.argv.is_empty() {
        return Err(ResumeRefusal::IncompleteConfig(
            "stored resume record has empty argv".into(),
        ));
    }

    let target_dir = record
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| fallback_cwd.map(Path::to_path_buf))
        .ok_or_else(|| ResumeRefusal::MissingDirectory("<none>".into()))?;
    if !dir_exists(&target_dir) {
        return Err(ResumeRefusal::MissingDirectory(
            target_dir.display().to_string(),
        ));
    }

    // Collect any extra wrapper names declared in rules so we can locate the
    // wrapped program without ever stripping the wrapper prefix.
    let extra_wrappers: Vec<&str> = config
        .rules
        .iter()
        .flat_map(|r| r.sandbox_wrappers.iter().map(String::as_str))
        .collect();
    let prog_idx = find_wrapped_program_index(&record.argv, &extra_wrappers);
    let program_raw = &record.argv[prog_idx];
    let program_name = executable_basename(program_raw);

    let rule = config
        .rules
        .iter()
        .find(|rule| program_matches(&rule.program, program_raw, &program_name))
        .ok_or_else(|| ResumeRefusal::UntrustedProgram(program_name.clone()))?;

    let dir_allowed = rule
        .allowed_dirs
        .iter()
        .any(|allowed| path_is_within(&target_dir, Path::new(allowed)));
    if !dir_allowed {
        return Err(ResumeRefusal::DirectoryNotAllowed {
            program: program_name,
            dir: target_dir.display().to_string(),
        });
    }

    let program_args = &record.argv[prog_idx + 1..];
    if let Some(subcommand) = first_positional_subcommand(program_args, &rule.args)
        && rule
            .excluded_subcommands
            .iter()
            .any(|excluded| excluded == subcommand)
    {
        return Err(ResumeRefusal::ExcludedSubcommand {
            program: program_name,
            subcommand: subcommand.to_owned(),
        });
    }

    // Reconstruct argv starting with the untouched sandbox wrapper prefix + program.
    let mut final_argv = Vec::with_capacity(record.argv.len());
    final_argv.extend_from_slice(&record.argv[..=prog_idx]);

    let mut sensitive_flags: Vec<&str> = Vec::new();
    for arg_rule in &rule.args {
        if arg_rule.sensitive
            && let Some(flag) = arg_rule.flag.as_deref()
        {
            sensitive_flags.push(flag);
        }
    }

    let mut i = 0;
    while i < program_args.len() {
        let arg = &program_args[i];
        if let Some((matched, consumed)) = match_arg_rule(program_args, i, &rule.args) {
            match matched.action {
                ArgAction::Keep => {
                    final_argv.extend_from_slice(&program_args[i..i + consumed]);
                }
                ArgAction::Drop => {}
                ArgAction::Refuse => {
                    let display_arg =
                        if matched.sensitive || is_sensitive_arg(arg, &sensitive_flags) {
                            redact_single_arg(arg)
                        } else {
                            arg.clone()
                        };
                    return Err(ResumeRefusal::RefusedArgument {
                        program: program_name,
                        arg: display_arg,
                    });
                }
            }
            i += consumed;
        } else {
            match rule.default_arg_action {
                ArgAction::Keep => final_argv.push(arg.clone()),
                ArgAction::Drop => {}
                ArgAction::Refuse => {
                    let display_arg = if is_sensitive_arg(arg, &sensitive_flags) {
                        redact_single_arg(arg)
                    } else {
                        arg.clone()
                    };
                    return Err(ResumeRefusal::RefusedArgument {
                        program: program_name,
                        arg: display_arg,
                    });
                }
            }
            i += 1;
        }
    }

    let redacted_argv = redact_argv(&final_argv, &sensitive_flags, None);
    Ok(AuthorizedResumeExec {
        argv: final_argv,
        cwd: target_dir,
        program: program_name,
        redacted_argv,
    })
}

/// Locate the index of the wrapped program inside `argv`, skipping any leading
/// sandbox wrapper invocations (`bwrap`, `sandbox-exec`, `env`, etc.).
///
/// Always returns a valid index in `0..argv.len()`. Never modifies `argv`.
pub fn find_wrapped_program_index(argv: &[String], extra_wrappers: &[&str]) -> usize {
    let mut idx = 0;
    while idx < argv.len() {
        let base = executable_basename(&argv[idx]);
        let is_wrapper = BUILTIN_SANDBOX_WRAPPERS
            .iter()
            .any(|w| base.eq_ignore_ascii_case(w))
            || extra_wrappers.iter().any(|w| base.eq_ignore_ascii_case(w));
        if !is_wrapper {
            return idx;
        }
        let next = skip_wrapper_args(&base, argv, idx + 1);
        if next >= argv.len() || next <= idx {
            return idx;
        }
        idx = next;
    }
    0
}

fn skip_wrapper_args(wrapper: &str, argv: &[String], mut i: usize) -> usize {
    if wrapper.eq_ignore_ascii_case("env") {
        while i < argv.len() {
            let a = &argv[i];
            if a == "--" {
                return i + 1;
            }
            if a == "-u" || a == "-C" || a == "-S" {
                i += 2;
                continue;
            }
            if a.starts_with('-') || a.contains('=') {
                i += 1;
                continue;
            }
            return i;
        }
        return i;
    }
    if wrapper.eq_ignore_ascii_case("sandbox-exec") {
        while i < argv.len() {
            let a = &argv[i];
            if a == "--" {
                return i + 1;
            }
            if a == "-f" || a == "-p" || a == "-n" || a == "-D" {
                i += 2;
                continue;
            }
            if a.starts_with('-') {
                i += 1;
                continue;
            }
            return i;
        }
        return i;
    }
    // bwrap / firejail / nsjail / systemd-run / flatpak-spawn / custom:
    // prefer explicit `--` delimiter when present.
    if let Some(pos) = argv[i..].iter().position(|a| a == "--") {
        return i + pos + 1;
    }
    while i < argv.len() {
        let a = &argv[i];
        if !a.starts_with('-') {
            return i;
        }
        i += 1;
    }
    i
}

fn first_positional_subcommand<'a>(args: &'a [String], rules: &[ArgRule]) -> Option<&'a str> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            return args.get(i + 1).map(String::as_str);
        }
        if let Some((_, consumed)) = match_arg_rule(args, i, rules) {
            if arg.starts_with('-') {
                i += consumed;
                continue;
            }
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(arg.as_str());
    }
    None
}

fn match_arg_rule<'a>(
    args: &[String],
    idx: usize,
    rules: &'a [ArgRule],
) -> Option<(&'a ArgRule, usize)> {
    let arg = &args[idx];
    for rule in rules {
        if let Some(flag) = &rule.flag {
            if arg == flag {
                let consumed = if rule.takes_value && idx + 1 < args.len() {
                    2
                } else {
                    1
                };
                return Some((rule, consumed));
            }
            if rule.takes_value
                && let Some(rest) = arg.strip_prefix(flag.as_str())
                && rest.starts_with('=')
            {
                return Some((rule, 1));
            }
        }
        if let Some(regex) = &rule.pattern
            && regex.is_match(arg)
        {
            let consumed = if rule.takes_value && idx + 1 < args.len() && !arg.contains('=') {
                2
            } else {
                1
            };
            return Some((rule, consumed));
        }
    }
    None
}

fn program_matches(rule_program: &str, raw_program: &str, basename: &str) -> bool {
    if rule_program.contains('/') || rule_program.contains('\\') {
        normalize_path_for_compare(Path::new(rule_program))
            == normalize_path_for_compare(Path::new(raw_program))
    } else {
        let rule_base = executable_basename(rule_program);
        if cfg!(windows) {
            basename.eq_ignore_ascii_case(&rule_base)
        } else {
            basename == rule_base
        }
    }
}

/// Extract the executable basename, stripping `.exe` / `.cmd` / `.bat` on Windows.
pub fn executable_basename(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = name.to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat"] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_owned();
        }
    }
    name.to_owned()
}

fn is_absolute_path_str(path: &str) -> bool {
    if Path::new(path).is_absolute() {
        return true;
    }
    // Also accept POSIX absolute paths on Windows tests and Windows drive paths on Unix tests.
    let b = path.as_bytes();
    path.starts_with('/')
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/'))
}

fn path_is_within(candidate: &Path, allowed: &Path) -> bool {
    let cand = normalize_path_for_compare(candidate);
    let base = normalize_path_for_compare(allowed);
    if base.is_empty() {
        return false;
    }
    if cand.len() < base.len() {
        return false;
    }
    cand.iter().zip(base.iter()).all(|(c, b)| {
        if cfg!(windows) {
            c.eq_ignore_ascii_case(b)
        } else {
            c == b
        }
    })
}

fn normalize_path_for_compare(path: &Path) -> Vec<String> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => parts.push(p.as_os_str().to_string_lossy().into_owned()),
            Component::RootDir => parts.push("/".to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
        }
    }
    parts
}

/// Redact sensitive arguments and any occurrence of the per-pane resume token
/// from an `argv` vector before logging or emitting diagnostics.
pub fn redact_argv(
    argv: &[String],
    extra_sensitive_flags: &[&str],
    token: Option<&PaneResumeToken>,
) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len());
    let mut redact_next = false;
    for arg in argv {
        if redact_next {
            out.push("[REDACTED]".to_owned());
            redact_next = false;
            continue;
        }
        if let Some(tok) = token
            && !tok.as_str().is_empty()
            && arg.contains(tok.as_str())
        {
            out.push("[REDACTED]".to_owned());
            continue;
        }
        if is_sensitive_arg(arg, extra_sensitive_flags) {
            if let Some((flag, _)) = arg.split_once('=') {
                out.push(format!("{flag}=[REDACTED]"));
            } else {
                out.push(arg.clone());
                redact_next = true;
            }
        } else {
            out.push(arg.clone());
        }
    }
    out
}

fn is_sensitive_arg(arg: &str, extra_sensitive_flags: &[&str]) -> bool {
    let flag_part = arg.split_once('=').map_or(arg, |(f, _)| f);
    if extra_sensitive_flags
        .iter()
        .any(|f| flag_part.eq_ignore_ascii_case(f))
    {
        return true;
    }
    let lower = flag_part.to_ascii_lowercase();
    if lower.starts_with('-') || arg.contains('=') {
        return SENSITIVE_FLAG_HINTS.iter().any(|hint| lower.contains(hint));
    }
    false
}

fn redact_single_arg(arg: &str) -> String {
    if let Some((flag, _)) = arg.split_once('=') {
        format!("{flag}=[REDACTED]")
    } else {
        arg.to_owned()
    }
}

/// Redact any per-pane resume token and raw OSC 7577 sequences from diagnostic text.
pub fn redact_diagnostic_text(text: &str, token: Option<&PaneResumeToken>) -> String {
    let mut out = text.to_owned();
    if let Some(tok) = token
        && !tok.as_str().is_empty()
    {
        out = out.replace(tok.as_str(), "[REDACTED]");
    }
    // Scrub any embedded OSC 7577 sequence payloads.
    while let Some(start) = out.find("\x1b]7577;") {
        let rest = &out[start + 7..];
        let end_rel = rest
            .find('\x07')
            .map(|p| p + 1)
            .or_else(|| rest.find("\x1b\\").map(|p| p + 2))
            .unwrap_or(rest.len());
        out.replace_range(start..start + 7 + end_rel, "[OSC-7577-REDACTED]");
    }
    out
}

/// Redacted, non-secret diagnostic summary of a pane's resume state.
///
/// Safe to include in diagnostics views and debug info. Never contains tokens,
/// MACs, or unredacted sensitive arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeDiagnostic {
    pub has_record: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redacted_argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_rejection: Option<String>,
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rules_toml() -> &'static str {
        r#"
version = 1

[[rule]]
program = "pi"
allowed_dirs = ["/work/projects", "C:\\work\\projects"]
excluded_subcommands = ["update", "config"]
default_arg_action = "keep"

[[rule.args]]
flag = "--session"
takes_value = true
action = "keep"

[[rule.args]]
flag = "--api-key"
takes_value = true
action = "drop"
sensitive = true

[[rule.args]]
flag = "--dangerously-skip-permissions"
action = "refuse"
"#
    }

    #[test]
    fn osc_7577_set_and_clear_round_trip_with_mac_and_argv_boundaries() {
        let token = PaneResumeToken::from_secret("super-secret-pane-token");
        let argv = vec![
            "pi".to_owned(),
            "--session".to_owned(),
            "/work/projects/my session/s.jsonl".to_owned(),
        ];
        let osc = format_osc_7577_set(&token, 4242, 1_700_000_000, Some("/work/projects"), &argv);
        let payload = osc
            .strip_prefix("\x1b]")
            .unwrap()
            .strip_suffix('\x07')
            .unwrap();
        let raw = parse_osc_7577(payload.as_bytes()).expect("valid set payload");
        let accepted =
            authorize_accept(&raw, &token, 1_700_000_010, None, |pid| pid == 4242).unwrap();
        assert_eq!(
            accepted,
            AcceptedResumeReport::Set {
                argv: argv.clone(),
                cwd: Some("/work/projects".to_owned()),
                pid: 4242,
                ts: 1_700_000_000,
            }
        );

        // Argv boundary forgery must fail MAC verification:
        // ["a b", "c"] vs ["a", "b c"]
        let mac_a = token.sign_set(4242, 1_700_000_000, None, &["a b".into(), "c".into()]);
        let mac_b = token.sign_set(4242, 1_700_000_000, None, &["a".into(), "b c".into()]);
        assert_ne!(mac_a, mac_b, "MAC must bind argv boundaries");

        // Clear report omits argv and is accepted cleanly.
        let clear_osc = format_osc_7577_clear(&token, 4242, 1_700_000_020);
        let clear_payload = clear_osc
            .strip_prefix("\x1b]")
            .unwrap()
            .strip_suffix('\x07')
            .unwrap();
        assert!(!clear_payload.contains("argv"));
        let clear_raw = parse_osc_7577(clear_payload.as_bytes()).expect("valid clear payload");
        let clear_accepted = authorize_accept(
            &clear_raw,
            &token,
            1_700_000_025,
            Some(1_700_000_000),
            |pid| pid == 4242,
        )
        .unwrap();
        assert_eq!(
            clear_accepted,
            AcceptedResumeReport::Clear {
                pid: 4242,
                ts: 1_700_000_020,
            }
        );
    }

    #[test]
    fn accept_rejects_bad_token_foreign_pid_and_stale_timestamp() {
        let token = PaneResumeToken::from_secret("good-token");
        let wrong = PaneResumeToken::from_secret("wrong-token");
        let argv = vec!["pi".to_owned()];
        let osc = format_osc_7577_set(&wrong, 100, 1_700_000_000, None, &argv);
        let raw = parse_osc_7577(
            osc.strip_prefix("\x1b]")
                .unwrap()
                .strip_suffix('\x07')
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            authorize_accept(&raw, &token, 1_700_000_005, None, |_| true),
            Err(ResumeRejectReason::InvalidMac)
        );

        let good_osc = format_osc_7577_set(&token, 999, 1_700_000_000, None, &argv);
        let good_raw = parse_osc_7577(
            good_osc
                .strip_prefix("\x1b]")
                .unwrap()
                .strip_suffix('\x07')
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            authorize_accept(&good_raw, &token, 1_700_000_005, None, |pid| pid == 100),
            Err(ResumeRejectReason::PidNotOwned { reported_pid: 999 })
        );
        assert!(matches!(
            authorize_accept(&good_raw, &token, 1_700_001_000, None, |_| true),
            Err(ResumeRejectReason::TimestampOutOfWindow { .. })
        ));
        assert!(matches!(
            authorize_accept(
                &good_raw,
                &token,
                1_700_000_010,
                Some(1_700_000_005),
                |_| true
            ),
            Err(ResumeRejectReason::StaleTimestamp { .. })
        ));
    }

    #[test]
    fn trust_rules_evaluate_dirs_subcommands_args_and_preserve_sandbox_wrappers() {
        let cfg = ResumeTrustConfig::parse_toml(sample_rules_toml()).unwrap();

        // Sandbox wrapper preserved, --api-key dropped, --session kept with spaces intact.
        let record = StoredResumeRecord {
            version: 1,
            host: "local".into(),
            argv: vec![
                "bwrap".into(),
                "--ro-bind".into(),
                "/usr".into(),
                "/usr".into(),
                "--".into(),
                "pi".into(),
                "--session".into(),
                "/work/projects/my file.jsonl".into(),
                "--api-key".into(),
                "sk-live-secret".into(),
            ],
            cwd: Some("/work/projects/app".into()),
            owning_pid: 123,
            reported_ts: 1_700_000_000,
            attempted: false,
        };
        let exec = authorize_execute(&record, Ok(&cfg), "local", None, |_| true).unwrap();
        assert_eq!(
            exec.argv,
            vec![
                "bwrap",
                "--ro-bind",
                "/usr",
                "/usr",
                "--",
                "pi",
                "--session",
                "/work/projects/my file.jsonl",
            ]
        );
        assert_eq!(exec.cwd, PathBuf::from("/work/projects/app"));

        // Excluded subcommand refused.
        let mut sub_rec = record.clone();
        sub_rec.argv = vec!["pi".into(), "update".into()];
        assert!(matches!(
            authorize_execute(&sub_rec, Ok(&cfg), "local", None, |_| true),
            Err(ResumeRefusal::ExcludedSubcommand { .. })
        ));

        // Refused argument refused.
        let mut arg_rec = record.clone();
        arg_rec.argv = vec!["pi".into(), "--dangerously-skip-permissions".into()];
        assert!(matches!(
            authorize_execute(&arg_rec, Ok(&cfg), "local", None, |_| true),
            Err(ResumeRefusal::RefusedArgument { .. })
        ));

        // Disallowed directory refused.
        let mut dir_rec = record.clone();
        dir_rec.cwd = Some("/tmp/untrusted".into());
        assert!(matches!(
            authorize_execute(&dir_rec, Ok(&cfg), "local", None, |_| true),
            Err(ResumeRefusal::DirectoryNotAllowed { .. })
        ));

        // Missing directory refused.
        assert!(matches!(
            authorize_execute(&record, Ok(&cfg), "local", None, |_| false),
            Err(ResumeRefusal::MissingDirectory(_))
        ));

        // One-shot auto-attempt refused on second attempt.
        let mut attempted_rec = record.clone();
        attempted_rec.attempted = true;
        assert_eq!(
            authorize_execute(&attempted_rec, Ok(&cfg), "local", None, |_| true),
            Err(ResumeRefusal::AlreadyAttempted)
        );
    }

    #[test]
    fn incomplete_toml_config_fails_closed() {
        assert!(matches!(
            ResumeTrustConfig::parse_toml("not = [valid"),
            Err(ResumeRefusal::IncompleteConfig(_))
        ));
        assert!(matches!(
            ResumeTrustConfig::parse_toml("[[rule]]\nprogram = \"pi\"\nallowed_dirs = [\"/a\"]"),
            Err(ResumeRefusal::IncompleteConfig(_))
        ));
        assert!(matches!(
            ResumeTrustConfig::parse_toml("version = 1\n[[rule]]\nprogram = \"pi\""),
            Err(ResumeRefusal::IncompleteConfig(_))
        ));
        assert!(matches!(
            ResumeTrustConfig::parse_toml(
                "version = 1\n[[rule]]\nprogram = \"pi\"\nallowed_dirs = [\"/a\"]\n[[rule.args]]\nflag = \"--x\"\naction = \"bogus\""
            ),
            Err(ResumeRefusal::IncompleteConfig(_))
        ));
    }

    #[test]
    fn token_and_sensitive_args_are_redacted_in_debug_and_diagnostics() {
        let token = PaneResumeToken::from_secret("top-secret-hex-value");
        assert!(!format!("{token:?}").contains("top-secret-hex-value"));
        assert!(format!("{token:?}").contains("[REDACTED]"));

        let argv = vec![
            "pi".into(),
            "--api-key".into(),
            "sk-12345".into(),
            "--token=bearer-xyz".into(),
            "--session".into(),
            "/work/s.jsonl".into(),
        ];
        let redacted = redact_argv(&argv, &["--api-key"], Some(&token));
        assert_eq!(
            redacted,
            vec![
                "pi",
                "--api-key",
                "[REDACTED]",
                "--token=[REDACTED]",
                "--session",
                "/work/s.jsonl",
            ]
        );

        let diag = redact_diagnostic_text(
            "failed token=top-secret-hex-value osc=\x1b]7577;{\"mac\":\"abc\"}\x07 ok",
            Some(&token),
        );
        assert!(!diag.contains("top-secret-hex-value"));
        assert!(!diag.contains("abc"));
        assert!(diag.contains("[REDACTED]"));
        assert!(diag.contains("[OSC-7577-REDACTED]"));
    }
}
