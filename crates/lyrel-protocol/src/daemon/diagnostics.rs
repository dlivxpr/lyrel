//! Server capability diagnostics, uptime formatting, and redacted Version/Debug
//! info builders shared across `lyrel-cli` and `lyrel-app` (#567).
//!
//! Pure GPUI-free logic so CLI `lyrel doctor` and Settings -> About evaluate
//! endpoint compatibility, missing capabilities, and diagnostic redaction with
//! the exact same contract.

use std::fmt::Write as _;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::program_resume::redact_diagnostic_text;
use crate::daemon::control::{CONTROL_VERSION, ControlHelloOk, ServerStatus, feature};
use crate::daemon::protocol::{
    FEATURE_FORWARD_STATE, FEATURE_MULTI_CLIENT, FEATURE_PROGRAM_RESUME, FEATURE_VIEWPORT_ATTACH,
    PROTOCOL_VERSION,
};

/// One expected capability missing from a connected endpoint, together with an
/// explicit user-facing reason explaining what is degraded and how to fix it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGap {
    pub capability: String,
    pub reason: String,
}

/// Evaluated diagnostic summary for one daemon endpoint (local or remote).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointDiagnostic {
    pub label: String,
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panes: Option<u64>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub incompatibilities: Vec<String>,
    #[serde(default)]
    pub missing_capabilities: Vec<CapabilityGap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Core capabilities expected on a current-build endpoint, with explicit
/// explanations surfaced whenever an older peer omits one.
const EXPECTED_CAPABILITIES: &[(&str, &str)] = &[
    (
        feature::MACHINE_TREE,
        "workspace and tab layout sync is unavailable; update or restart this server",
    ),
    (
        feature::TAB_HIBERNATE,
        "two-phase tab hibernation is unavailable; update or restart this server",
    ),
    (
        feature::UNDO_CLOSE,
        "60-second undo-close retention is unavailable; update or restart this server",
    ),
    (
        feature::WORKSPACE_STOP,
        "workspace process stop is unavailable; update or restart this server",
    ),
    (
        feature::BULK_TRANSFER,
        "chunked bulk transfers and ETag validation are unavailable; update or restart this server",
    ),
    (
        feature::MULTI_CLIENT,
        "batched attach tickets and multi-client observation are unavailable; update or restart this server",
    ),
    (
        feature::BROWSER_HANDOFF,
        "remote browser hand-off is unavailable; update or restart this server",
    ),
    (
        FEATURE_VIEWPORT_ATTACH,
        "viewport-first reconnect is unavailable; update or restart this server",
    ),
    (
        FEATURE_FORWARD_STATE,
        "live port forward lifecycle states are unavailable; update or restart this server",
    ),
    (
        FEATURE_MULTI_CLIENT,
        "read-only observer sessions and explicit takeover are unavailable; update or restart this server",
    ),
    (
        FEATURE_PROGRAM_RESUME,
        "OSC 7577 program resume is unavailable; update or restart this server",
    ),
];

/// Evaluate a reachable daemon endpoint from its [`ControlHelloOk`] and
/// optional [`ServerStatus`].
pub fn evaluate_endpoint(
    label: impl Into<String>,
    hello: &ControlHelloOk,
    status: Option<&ServerStatus>,
) -> EndpointDiagnostic {
    let client_build = env!("CARGO_PKG_VERSION");
    let mut incompatibilities = Vec::new();

    if hello.control_version != CONTROL_VERSION {
        incompatibilities.push(format!(
            "control protocol mismatch: server speaks v{}, this client expects v{CONTROL_VERSION}",
            hello.control_version
        ));
    }
    if hello.protocol_version != PROTOCOL_VERSION {
        incompatibilities.push(format!(
            "pane protocol mismatch: server speaks v{}, this client expects v{PROTOCOL_VERSION}",
            hello.protocol_version
        ));
    }
    if !hello.build.is_empty() && hello.build != client_build {
        incompatibilities.push(format!(
            "server build {} differs from client build {client_build} — restart server to align",
            hello.build
        ));
    }

    let mut missing_capabilities = Vec::new();
    for &(cap, reason) in EXPECTED_CAPABILITIES {
        if !hello.has_feature(cap) {
            missing_capabilities.push(CapabilityGap {
                capability: cap.to_string(),
                reason: reason.to_string(),
            });
        }
    }

    let uptime_secs = status
        .map(|s| s.uptime_secs)
        .or_else(|| hello.uptime_secs());

    let mut features = hello.features.clone();
    features.sort_unstable();
    features.dedup();

    EndpointDiagnostic {
        label: label.into(),
        reachable: true,
        build: (!hello.build.is_empty()).then(|| hello.build.clone()),
        os: hello.os.clone(),
        control_version: Some(hello.control_version),
        protocol_version: Some(hello.protocol_version),
        uptime_secs,
        pid: status.map(|s| s.pid),
        panes: status.map(|s| s.panes),
        features,
        incompatibilities,
        missing_capabilities,
        error: None,
    }
}

/// Build an [`EndpointDiagnostic`] for an unreachable endpoint.
pub fn unreachable_endpoint(
    label: impl Into<String>,
    error: impl Into<String>,
) -> EndpointDiagnostic {
    EndpointDiagnostic {
        label: label.into(),
        reachable: false,
        build: None,
        os: None,
        control_version: None,
        protocol_version: None,
        uptime_secs: None,
        pid: None,
        panes: None,
        features: Vec::new(),
        incompatibilities: Vec::new(),
        missing_capabilities: Vec::new(),
        error: Some(error.into()),
    }
}

/// Format an uptime duration in seconds into a compact human-readable string.
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

/// Redact tokens, credentials, URL userinfo, authorization headers, OSC 7577
/// payloads, and sensitive CLI/environment arguments from diagnostic output.
pub fn redact_diagnostic_bundle(input: &str) -> String {
    let mut out = redact_diagnostic_text(input, None);

    // 1. URL credentials: scheme://user:pass@host -> scheme://[REDACTED]@host
    static RE_URL_CREDS: OnceLock<Regex> = OnceLock::new();
    let re_url = RE_URL_CREDS
        .get_or_init(|| Regex::new(r"(?i)([a-z][a-z0-9+.-]*://)([^/\s:@]+:[^/\s@]+)@").unwrap());
    out = re_url.replace_all(&out, "${1}[REDACTED]@").into_owned();

    // 2. HTTP Authorization / Bearer / Basic headers or tokens.
    static RE_BEARER: OnceLock<Regex> = OnceLock::new();
    let re_bearer = RE_BEARER
        .get_or_init(|| Regex::new(r"(?i)\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{6,}").unwrap());
    out = re_bearer.replace_all(&out, "${1} [REDACTED]").into_owned();

    // 3. Key=value or --flag=value or ENV_VAR=value where key contains a sensitive hint.
    static RE_KV_EQ: OnceLock<Regex> = OnceLock::new();
    let re_kv_eq = RE_KV_EQ.get_or_init(|| {
        Regex::new(
            r#"(?i)(--?[a-z0-9._-]*(?:token|secret|password|passwd|api[-_]?key|auth|credential|private[-_]?key)[a-z0-9._-]*|[a-z0-9_]*(?:TOKEN|SECRET|PASSWORD|PASSWD|API_KEY|APIKEY|AUTH|CREDENTIAL|PRIVATE_KEY)[a-z0-9_]*)=(?:'[^']*'|"[^"]*"|\S+)"#,
        )
        .unwrap()
    });
    out = re_kv_eq.replace_all(&out, "${1}=[REDACTED]").into_owned();

    // 4. Separate-arg sensitive CLI flags: `--token secret`, `--api-key xyz`
    static RE_FLAG_SPACE: OnceLock<Regex> = OnceLock::new();
    let re_flag_space = RE_FLAG_SPACE.get_or_init(|| {
        Regex::new(
            r#"(?i)(--?[a-z0-9._-]*(?:token|secret|password|passwd|api[-_]?key|auth|credential|private[-_]?key)[a-z0-9._-]*)\s+(?:'[^']*'|"[^"]*"|[^\s-]+[^\s]*)"#,
        )
        .unwrap()
    });
    out = re_flag_space
        .replace_all(&out, "${1} [REDACTED]")
        .into_owned();

    // 5. Well-known API / VCS token prefixes (GitHub, OpenAI/Anthropic/generic sk-, Slack, AWS).
    static RE_KNOWN_TOKENS: OnceLock<Regex> = OnceLock::new();
    let re_known = RE_KNOWN_TOKENS.get_or_init(|| {
        Regex::new(
            r"\b(?:ghp_[A-Za-z0-9]{16,}|gho_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|sk-[A-Za-z0-9_-]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})\b",
        )
        .unwrap()
    });
    out = re_known.replace_all(&out, "[REDACTED]").into_owned();

    out
}

/// Inputs for building redacted Version Info and Debug Info bundles.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticSnapshot {
    pub app_name: String,
    pub app_build: String,
    pub os: String,
    pub arch: String,
    pub endpoints: Vec<EndpointDiagnostic>,
    pub ssh_agent_summary: Option<String>,
    pub extra_notes: Vec<(String, String)>,
}

/// Render redacted Version Info suitable for preview and clipboard copy.
pub fn build_version_info(snapshot: &DiagnosticSnapshot) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} {}", snapshot.app_name, snapshot.app_build);
    let _ = writeln!(out, "OS: {} ({})", snapshot.os, snapshot.arch);
    let _ = writeln!(
        out,
        "Client Protocol: control v{CONTROL_VERSION}, pane v{PROTOCOL_VERSION}"
    );
    for ep in &snapshot.endpoints {
        if ep.reachable {
            let build = ep.build.as_deref().unwrap_or("unknown");
            let proto = match (ep.control_version, ep.protocol_version) {
                (Some(c), Some(p)) => format!("control v{c}, pane v{p}"),
                _ => "unknown".to_string(),
            };
            let uptime = ep
                .uptime_secs
                .map(format_uptime)
                .unwrap_or_else(|| "unknown".to_string());
            let _ = writeln!(
                out,
                "Server [{}]: build {}, {}, uptime {}",
                ep.label, build, proto, uptime
            );
        } else {
            let err = ep.error.as_deref().unwrap_or("unreachable");
            let _ = writeln!(out, "Server [{}]: unreachable ({err})", ep.label);
        }
    }
    redact_diagnostic_bundle(out.trim_end())
}

/// Render redacted Debug Info (full diagnostics + capabilities + notes)
/// suitable for preview and clipboard copy.
pub fn build_debug_info(snapshot: &DiagnosticSnapshot) -> String {
    let mut out = build_version_info(snapshot);
    out.push('\n');

    for ep in &snapshot.endpoints {
        let _ = writeln!(out, "\n--- Endpoint: {} ---", ep.label);
        if !ep.reachable {
            let err = ep.error.as_deref().unwrap_or("unreachable");
            let _ = writeln!(out, "Status: unreachable ({err})");
            continue;
        }
        if let Some(os) = &ep.os {
            let _ = writeln!(out, "Host OS: {os}");
        }
        if let Some(pid) = ep.pid {
            let _ = writeln!(out, "PID: {pid}");
        }
        if let Some(panes) = ep.panes {
            let _ = writeln!(out, "Panes: {panes}");
        }
        let _ = writeln!(
            out,
            "Capabilities ({}): {}",
            ep.features.len(),
            if ep.features.is_empty() {
                "none".to_string()
            } else {
                ep.features.join(", ")
            }
        );
        if !ep.incompatibilities.is_empty() {
            let _ = writeln!(out, "Incompatibilities:");
            for reason in &ep.incompatibilities {
                let _ = writeln!(out, "  - {reason}");
            }
        }
        if !ep.missing_capabilities.is_empty() {
            let _ = writeln!(out, "Missing Capabilities:");
            for gap in &ep.missing_capabilities {
                let _ = writeln!(out, "  - {}: {}", gap.capability, gap.reason);
            }
        }
    }

    if let Some(agent) = &snapshot.ssh_agent_summary {
        let _ = writeln!(out, "\nSSH Agent: {agent}");
    }
    if !snapshot.extra_notes.is_empty() {
        let _ = writeln!(out, "\nEnvironment / Config (redacted):");
        for (k, v) in &snapshot.extra_notes {
            let _ = writeln!(out, "  {k}: {v}");
        }
    }

    redact_diagnostic_bundle(out.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::DaemonVersion;

    fn full_hello(started_at: Option<u64>) -> ControlHelloOk {
        let mut features = vec![
            feature::CONTROL.to_string(),
            feature::HOST_RPC.to_string(),
            feature::MACHINE_TREE.to_string(),
            feature::TAB_HIBERNATE.to_string(),
            feature::UNDO_CLOSE.to_string(),
            feature::WORKSPACE_STOP.to_string(),
            feature::BULK_TRANSFER.to_string(),
            feature::MULTI_CLIENT.to_string(),
            feature::BROWSER_HANDOFF.to_string(),
        ];
        features.extend(DaemonVersion::current().features);
        ControlHelloOk {
            control_version: CONTROL_VERSION,
            protocol_version: PROTOCOL_VERSION,
            build: env!("CARGO_PKG_VERSION").to_string(),
            separator: '/',
            home: "/home/dev".to_string(),
            os: Some("linux".to_string()),
            agent_environment: None,
            features,
            instance: "inst-1".to_string(),
            started_at,
        }
    }

    #[test]
    fn control_hello_ok_without_started_at_decodes_cleanly() {
        let legacy_json = serde_json::json!({
            "control_version": CONTROL_VERSION,
            "protocol_version": PROTOCOL_VERSION,
            "build": "26.7.0",
            "separator": "/",
            "home": "/home/old",
            "features": ["control"],
            "instance": "legacy"
        });
        let decoded: ControlHelloOk = serde_json::from_value(legacy_json).expect("decodes legacy");
        assert_eq!(decoded.started_at, None);
        assert_eq!(decoded.uptime_secs_at(1_700_000_000), None);
    }

    #[test]
    fn control_hello_ok_with_started_at_computes_uptime() {
        let hello = full_hello(Some(1_700_000_000));
        assert_eq!(hello.uptime_secs_at(1_700_003_661), Some(3_661));
        assert_eq!(format_uptime(3_661), "1h 1m");
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(125), "2m 5s");
        assert_eq!(format_uptime(90_000), "1d 1h");
    }

    #[test]
    fn evaluate_endpoint_reports_clean_current_server() {
        let hello = full_hello(Some(1_700_000_000));
        let diag = evaluate_endpoint("local", &hello, None);
        assert!(diag.reachable);
        assert!(
            diag.incompatibilities.is_empty(),
            "{:?}",
            diag.incompatibilities
        );
        assert!(
            diag.missing_capabilities.is_empty(),
            "{:?}",
            diag.missing_capabilities
        );
    }

    #[test]
    fn evaluate_endpoint_flags_mismatches_and_missing_capabilities() {
        let mut hello = full_hello(None);
        hello.control_version = CONTROL_VERSION - 1;
        hello.protocol_version = PROTOCOL_VERSION - 1;
        hello.build = "25.0.0".to_string();
        hello
            .features
            .retain(|f| f != feature::UNDO_CLOSE && f != FEATURE_PROGRAM_RESUME);

        let diag = evaluate_endpoint("remote:prod", &hello, None);
        assert_eq!(diag.incompatibilities.len(), 3);
        assert!(diag.incompatibilities[0].contains("control protocol mismatch"));
        assert!(diag.incompatibilities[1].contains("pane protocol mismatch"));
        assert!(diag.incompatibilities[2].contains("25.0.0"));
        assert!(
            diag.missing_capabilities
                .iter()
                .any(|g| g.capability == feature::UNDO_CLOSE && !g.reason.is_empty())
        );
        assert!(
            diag.missing_capabilities
                .iter()
                .any(|g| g.capability == FEATURE_PROGRAM_RESUME && !g.reason.is_empty())
        );
    }

    #[test]
    fn redact_diagnostic_bundle_scrubs_tokens_credentials_and_sensitive_args() {
        let raw = "\
proxy: http://alice:s3cr3tpass@proxy.internal:8080\n\
auth: Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig\n\
cli: pi --api-key=sk-ant-1234567890abcdef1234567890 --token supersecretval --session s1\n\
env: LYREL_RESUME_TOKEN=deadbeefcafebabe0123456789abcdef\n\
gh: ghp_1234567890abcdef1234567890abcdef1234\n\
osc: \x1b]7577;v=1;mac=abcd;argv=pi\x07";

        let redacted = redact_diagnostic_bundle(raw);
        assert!(!redacted.contains("s3cr3tpass"), "{redacted}");
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"), "{redacted}");
        assert!(!redacted.contains("sk-ant-1234567890"), "{redacted}");
        assert!(!redacted.contains("supersecretval"), "{redacted}");
        assert!(!redacted.contains("deadbeefcafebabe"), "{redacted}");
        assert!(!redacted.contains("ghp_1234567890"), "{redacted}");
        assert!(!redacted.contains("mac=abcd"), "{redacted}");
        assert!(
            redacted.contains("http://[REDACTED]@proxy.internal:8080"),
            "{redacted}"
        );
        assert!(redacted.contains("--session s1"), "{redacted}");
        assert!(redacted.contains("[OSC-7577-REDACTED]"), "{redacted}");
    }

    #[test]
    fn build_debug_info_redacts_extra_notes_and_includes_capabilities() {
        let snapshot = DiagnosticSnapshot {
            app_name: "Lyrel".to_string(),
            app_build: "26.8.0".to_string(),
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
            endpoints: vec![evaluate_endpoint("local", &full_hello(None), None)],
            ssh_agent_summary: Some("Connected (2 keys)".to_string()),
            extra_notes: vec![(
                "http_proxy".to_string(),
                "http://user:hunter2@127.0.0.1:7890".to_string(),
            )],
        };
        let debug = build_debug_info(&snapshot);
        assert!(debug.contains("Lyrel 26.8.0"), "{debug}");
        assert!(debug.contains("Capabilities ("), "{debug}");
        assert!(debug.contains("SSH Agent: Connected (2 keys)"), "{debug}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(
            debug.contains("http://[REDACTED]@127.0.0.1:7890"),
            "{debug}"
        );
    }
}
