use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::compat_registry::COMPAT_REGISTRY;
use lyrel_protocol::envelope::{
    WsInboundEnvelope, WsOutboundEnvelope, decode_inbound_envelope, decode_outbound_envelope,
};
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::session::{
    ALL_INBOUND_TAGS, ALL_OUTBOUND_TAGS, SessionDomain, SessionInboundMessage,
    SessionOutboundMessage, access, authentication, browser_automation,
    decode_session_inbound_json, decode_session_inbound_raw, decode_session_outbound_json,
    decode_session_outbound_raw, deprecated_slash_compat, hosts_hub, mcp_server, plugins,
    providers_usage, schedules, tunnels, voice_speech,
};
use lyrel_protocol::validation::WireDecodeError;
use serde_json::Value;

fn load_core_fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/paseo_v0224_core_rpcs.json")).unwrap()
}

fn load_ext_fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/paseo_v0224_extended_rpcs.json")).unwrap()
}

fn json_string_set(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn slice_set(tags: &[&str]) -> BTreeSet<String> {
    tags.iter().map(|s| (*s).to_owned()).collect()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn all_10_extended_domains_match_paseo_v0224_wire_tags_and_totals_are_288_322() {
    let ext_fixture = load_ext_fixture();
    let ext_domains = ext_fixture["domains"].as_object().unwrap();

    type DomainSpec = (
        &'static str,
        &'static [&'static str],
        &'static [&'static str],
        usize,
        usize,
    );
    let expected_ext: [DomainSpec; 9] = [
        (
            "Access",
            access::INBOUND_TAGS,
            access::OUTBOUND_TAGS,
            14,
            15,
        ),
        (
            "Authentication",
            authentication::INBOUND_TAGS,
            authentication::OUTBOUND_TAGS,
            7,
            9,
        ),
        (
            "HostsHub",
            hosts_hub::INBOUND_TAGS,
            hosts_hub::OUTBOUND_TAGS,
            16,
            18,
        ),
        (
            "Tunnels",
            tunnels::INBOUND_TAGS,
            tunnels::OUTBOUND_TAGS,
            5,
            6,
        ),
        (
            "McpServer",
            mcp_server::INBOUND_TAGS,
            mcp_server::OUTBOUND_TAGS,
            7,
            9,
        ),
        (
            "BrowserAutomation",
            browser_automation::INBOUND_TAGS,
            browser_automation::OUTBOUND_TAGS,
            2,
            2,
        ),
        (
            "Plugins",
            plugins::INBOUND_TAGS,
            plugins::OUTBOUND_TAGS,
            19,
            22,
        ),
        (
            "ProvidersUsage",
            providers_usage::INBOUND_TAGS,
            providers_usage::OUTBOUND_TAGS,
            15,
            19,
        ),
        (
            "VoiceSpeech",
            voice_speech::INBOUND_TAGS,
            voice_speech::OUTBOUND_TAGS,
            11,
            13,
        ),
    ];
    // Split schedule/* (9/9) and deprecated chat/* + loop/* (12/12) still match the golden
    // Paseo v0.22.4 LegacySlash fixture (21/21) verbatim.
    let mut legacy_slash_in = schedules::INBOUND_TAGS.to_vec();
    legacy_slash_in.extend_from_slice(deprecated_slash_compat::INBOUND_TAGS);
    let mut legacy_slash_out = schedules::OUTBOUND_TAGS.to_vec();
    legacy_slash_out.extend_from_slice(deprecated_slash_compat::OUTBOUND_TAGS);
    assert_eq!(schedules::INBOUND_TAGS.len(), 9);
    assert_eq!(schedules::OUTBOUND_TAGS.len(), 9);
    assert_eq!(deprecated_slash_compat::INBOUND_TAGS.len(), 12);
    assert_eq!(deprecated_slash_compat::OUTBOUND_TAGS.len(), 12);
    let legacy_entry = &ext_domains["LegacySlash"];
    let want_legacy_in = json_string_set(&legacy_entry["inbound_tags"]);
    let want_legacy_out = json_string_set(&legacy_entry["outbound_tags"]);
    assert_eq!(slice_set(&legacy_slash_in), want_legacy_in);
    assert_eq!(slice_set(&legacy_slash_out), want_legacy_out);
    assert_eq!(legacy_slash_in.len(), want_legacy_in.len());
    assert_eq!(legacy_slash_out.len(), want_legacy_out.len());

    let mut ext_in = legacy_slash_in.len();
    let mut ext_out = legacy_slash_out.len();
    for (name, in_tags, out_tags, want_in_len, want_out_len) in expected_ext {
        assert_eq!(in_tags.len(), want_in_len, "{name} inbound count mismatch");
        assert_eq!(
            out_tags.len(),
            want_out_len,
            "{name} outbound count mismatch"
        );
        let entry = &ext_domains[name];
        let want_in = json_string_set(&entry["inbound_tags"]);
        let want_out = json_string_set(&entry["outbound_tags"]);
        assert_eq!(slice_set(in_tags), want_in, "{name} inbound tags mismatch");
        assert_eq!(
            slice_set(out_tags),
            want_out,
            "{name} outbound tags mismatch"
        );
        assert_eq!(in_tags.len(), want_in.len(), "{name} duplicate inbound tag");
        assert_eq!(
            out_tags.len(),
            want_out.len(),
            "{name} duplicate outbound tag"
        );
        ext_in += in_tags.len();
        ext_out += out_tags.len();
    }
    assert_eq!(ext_in, 117);
    assert_eq!(ext_out, 134);

    // Grand totals across all 19 domains: 288 in / 322 out = 610 total.
    assert_eq!(ALL_INBOUND_TAGS.len(), 288);
    assert_eq!(ALL_OUTBOUND_TAGS.len(), 322);
    assert_eq!(ALL_INBOUND_TAGS.len() + ALL_OUTBOUND_TAGS.len(), 610);

    let in_unique: BTreeSet<&str> = ALL_INBOUND_TAGS.iter().copied().collect();
    let out_unique: BTreeSet<&str> = ALL_OUTBOUND_TAGS.iter().copied().collect();
    assert_eq!(in_unique.len(), 288, "duplicate inbound tags detected");
    assert_eq!(out_unique.len(), 322, "duplicate outbound tags detected");

    // Verify fixture union matches ALL_INBOUND_TAGS / ALL_OUTBOUND_TAGS exactly.
    let core_fixture = load_core_fixture();
    let mut fixture_in = BTreeSet::new();
    let mut fixture_out = BTreeSet::new();
    for map in [core_fixture["domains"].as_object().unwrap(), ext_domains] {
        for (_name, entry) in map {
            fixture_in.extend(json_string_set(&entry["inbound_tags"]));
            fixture_out.extend(json_string_set(&entry["outbound_tags"]));
        }
    }
    assert_eq!(slice_set(&ALL_INBOUND_TAGS), fixture_in);
    assert_eq!(slice_set(&ALL_OUTBOUND_TAGS), fixture_out);

    // Zero overlap with non-keepalive top-level WS / tunnel handshake envelope tags.
    let reserved_non_session = [
        "hello",
        "hello.proof",
        "tunnel_hello",
        "recording_state",
        "session",
        "hello.challenge",
        "hello.rejected",
        "tunnel_ready",
        "tunnel_error",
    ];
    for tag in reserved_non_session {
        assert!(
            !in_unique.contains(tag),
            "inbound session tag collides with top-level envelope '{tag}'"
        );
        assert!(
            !out_unique.contains(tag),
            "outbound session tag collides with top-level envelope '{tag}'"
        );
    }

    // Reverse RPC orientation for browser automation.
    assert!(browser_automation::OUTBOUND_TAGS.contains(&"browser.automation.execute.request"));
    assert!(browser_automation::INBOUND_TAGS.contains(&"browser.automation.execute.response"));
    assert!(!browser_automation::INBOUND_TAGS.contains(&"browser.automation.execute.request"));
    assert!(!browser_automation::OUTBOUND_TAGS.contains(&"browser.automation.execute.response"));

    // Every single tag dispatches to a non-UnknownVariant variant (never UnknownVariant).
    for tag in ALL_INBOUND_TAGS.iter() {
        let probe = format!(r#"{{"type":"{tag}"}}"#);
        if let Err(err) = decode_session_inbound_json(&probe) {
            assert!(
                !matches!(err, WireDecodeError::UnknownVariant { .. }),
                "inbound tag '{tag}' was not wired into dispatcher: {err}"
            );
        }
    }
    for tag in ALL_OUTBOUND_TAGS.iter() {
        let probe = format!(r#"{{"type":"{tag}"}}"#);
        if let Err(err) = decode_session_outbound_json(&probe) {
            assert!(
                !matches!(err, WireDecodeError::UnknownVariant { .. }),
                "outbound tag '{tag}' was not wired into dispatcher: {err}"
            );
        }
    }
}

#[test]
fn session_enums_stay_compact_with_all_18_domains() {
    assert!(
        std::mem::size_of::<SessionInboundMessage>() <= 64,
        "SessionInboundMessage too large: {} bytes",
        std::mem::size_of::<SessionInboundMessage>()
    );
    assert!(
        std::mem::size_of::<SessionOutboundMessage>() <= 64,
        "SessionOutboundMessage too large: {} bytes",
        std::mem::size_of::<SessionOutboundMessage>()
    );
}

#[test]
fn two_stage_dispatch_roundtrips_all_10_extended_domains() {
    let fixture = load_ext_fixture();

    let in_samples = fixture["samples"]["inbound"].as_object().unwrap();
    for (name, env_value) in in_samples {
        let env_json = serde_json::to_string(env_value).unwrap();
        let envelope = decode_inbound_envelope(&env_json).unwrap();
        let WsInboundEnvelope::Session { message } = envelope else {
            panic!("expected session envelope for {name}");
        };
        let decoded = decode_session_inbound_raw(&message)
            .unwrap_or_else(|err| panic!("inbound sample {name} failed: {err}"));
        let expected_tag = env_value["message"]["type"].as_str().unwrap();
        assert_eq!(decoded.wire_type(), expected_tag, "sample={name}");

        let reencoded = serde_json::to_string(&decoded).unwrap();
        let redecoded = decode_session_inbound_json(&reencoded)
            .unwrap_or_else(|err| panic!("roundtrip inbound {name} failed: {err}"));
        assert_eq!(redecoded.wire_type(), expected_tag, "roundtrip={name}");
    }

    let out_samples = fixture["samples"]["outbound"].as_object().unwrap();
    for (name, env_value) in out_samples {
        let env_json = serde_json::to_string(env_value).unwrap();
        let envelope = decode_outbound_envelope(&env_json).unwrap();
        let WsOutboundEnvelope::Session { message } = envelope else {
            panic!("expected session envelope for {name}");
        };
        let decoded = decode_session_outbound_raw(&message)
            .unwrap_or_else(|err| panic!("outbound sample {name} failed: {err}"));
        let expected_tag = env_value["message"]["type"].as_str().unwrap();
        assert_eq!(decoded.wire_type(), expected_tag, "sample={name}");

        let reencoded = serde_json::to_string(&decoded).unwrap();
        let redecoded = decode_session_outbound_json(&reencoded)
            .unwrap_or_else(|err| panic!("roundtrip outbound {name} failed: {err}"));
        assert_eq!(redecoded.wire_type(), expected_tag, "roundtrip={name}");
    }

    // Domain classification spot-checks across all 10 new domains.
    let checks: [(&str, SessionDomain); 10] = [
        ("access_status_get", SessionDomain::Access),
        ("authentication_start", SessionDomain::Authentication),
        ("hosts_link_ack", SessionDomain::HostsHub),
        ("tunnel_exposure_open", SessionDomain::Tunnels),
        ("mcp_server_configure", SessionDomain::McpServer),
        ("browser_host_register", SessionDomain::BrowserAutomation),
        ("plugin_rpc_invoke", SessionDomain::Plugins),
        (
            "providers_usage_list_reports",
            SessionDomain::ProvidersUsage,
        ),
        ("voice_dictation_start", SessionDomain::VoiceSpeech),
        ("legacy_chat_post", SessionDomain::DeprecatedSlashCompat),
    ];
    for (sample, domain) in checks {
        let raw = serde_json::to_string(&in_samples[sample]["message"]).unwrap();
        let decoded = decode_session_inbound_json(&raw).unwrap();
        assert_eq!(decoded.domain(), domain, "sample={sample}");
    }
}

#[test]
fn browser_automation_strict_allowlist_rejects_unknown_fields_and_others_allow_them() {
    let fixture = load_ext_fixture();
    let rejections = fixture["samples"]["strict_rejections"].as_object().unwrap();
    for key in [
        "execute_request_extra_field",
        "tab_target_extra_field",
        "list_tabs_args_extra_field",
        "new_tab_args_extra_field",
    ] {
        let raw = serde_json::to_string(&rejections[key]).unwrap();
        let err = decode_session_outbound_json(&raw)
            .expect_err(&format!("expected strict rejection for {key}"));
        assert!(
            matches!(err, WireDecodeError::Malformed { .. }),
            "case={key} got {err:?}"
        );
    }

    // Non-allowlisted inbound request silently ignores forward-compatible unknown fields.
    let raw_with_extra =
        r#"{"type":"access.status.get.request","requestId":"r1","futureField":42}"#;
    let msg = decode_session_inbound_json(raw_with_extra).unwrap();
    assert_eq!(msg.domain(), SessionDomain::Access);
}

#[test]
fn static_audit_deny_unknown_fields_exclusively_on_four_browser_automation_types() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();

    let expected_file = src_dir.join("session").join("browser_automation.rs");
    let expected_types: BTreeSet<&str> = [
        "BrowserAutomationExecuteRequest",
        "BrowserAutomationTabTarget",
        "BrowserAutomationListTabsArgs",
        "BrowserAutomationNewTabArgs",
    ]
    .into_iter()
    .collect();

    let mut total_count = 0usize;
    let mut found_types = BTreeSet::new();

    for path in files {
        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.contains("deny_unknown_fields") {
                assert_eq!(
                    path,
                    expected_file,
                    "forbidden deny_unknown_fields found in {}:{}",
                    path.display(),
                    idx + 1
                );
                total_count += 1;
                // Find the struct declaration immediately following this attribute.
                let struct_name = lines[idx + 1..]
                    .iter()
                    .find_map(|l| {
                        let trimmed = l.trim();
                        if trimmed.starts_with("pub struct ") {
                            trimmed
                                .trim_start_matches("pub struct ")
                                .split(|c: char| !c.is_alphanumeric() && c != '_')
                                .next()
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "deny_unknown_fields at line {} not attached to pub struct",
                            idx + 1
                        )
                    });
                found_types.insert(struct_name.to_owned());
            }
        }
    }

    assert_eq!(
        total_count, 4,
        "expected exactly 4 deny_unknown_fields attributes, found {total_count}"
    );
    let expected_owned: BTreeSet<String> = expected_types.into_iter().map(str::to_owned).collect();
    assert_eq!(found_types, expected_owned);
}

#[test]
fn static_audit_compat_markers_match_canonical_registry_expiry_dates() {
    let expected_dates: BTreeMap<&str, &str> = COMPAT_REGISTRY
        .iter()
        .map(|entry| (entry.marker, entry.remove_after))
        .collect();

    // Spot-check canonical registry contract.
    assert_eq!(expected_dates["projectMetadataAgentTitle"], "2026-12-16");
    for key in [
        "worktreeCli",
        "scheduleEveryMs",
        "checkoutForgeSetAutoMerge",
        "checkoutGithubSetAutoMerge",
        "githubCheckDetails",
        "forgeCheckDetails",
        "forgeSearch",
        "forgeProviders",
    ] {
        assert_eq!(expected_dates[key], "2027-01-17", "marker={key}");
    }
    for key in ["legacyExternalMcpPath", "mcpServer", "mcpServerOAuth"] {
        assert_eq!(expected_dates[key], "2027-06-14", "marker={key}");
    }

    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);

    let mut seen_markers = BTreeSet::new();
    for path in files {
        let content = fs::read_to_string(&path).unwrap();
        for (idx, line) in content.lines().enumerate() {
            let Some(pos) = line.find("COMPAT(") else {
                continue;
            };
            let rest = &line[pos + "COMPAT(".len()..];
            let Some(end) = rest.find(')') else {
                panic!("malformed COMPAT marker at {}:{}", path.display(), idx + 1);
            };
            let marker = &rest[..end];
            if let Some(expected_date) = expected_dates.get(marker) {
                // Canonical marker MUST include its exact ISO expiry date on the same line.
                assert!(
                    line.contains(expected_date),
                    "COMPAT({marker}) at {}:{} missing expected expiry date {expected_date}: {line}",
                    path.display(),
                    idx + 1
                );
                seen_markers.insert(marker.to_owned());
            }
        }
    }

    for marker in expected_dates.keys() {
        assert!(
            seen_markers.contains(*marker),
            "canonical COMPAT({marker}) marker not found anywhere in lyrel-protocol/src/"
        );
    }
}

#[test]
fn lyrel_extension_naming_guard_enforces_dotted_names() {
    // Accepted future Lyrel extension tags.
    for valid in [
        "lyrel.workflow.start.request",
        "lyrel.workflow.start.response",
        "lyrel.panel.layout.changed",
        "lyrel.agent.checkpoint.create.request",
    ] {
        assert!(
            validate_lyrel_extension_tag(valid).is_ok(),
            "expected valid extension tag '{valid}'"
        );
    }

    // Rejected legacy flat snake_case and slash styles, plus malformed dotted names.
    for invalid in [
        "create_workflow_request",
        "terminal_input",
        "chat/post",
        "schedule/create/response",
        "loop/run",
        "workflow.start.request",
        "lyrel.",
        "lyrel.only_one",
        "lyrel..empty.request",
        "lyrel.BadCase.start.request",
    ] {
        assert!(
            validate_lyrel_extension_tag(invalid).is_err(),
            "expected rejection for '{invalid}'"
        );
    }

    // Sanity check: legacy preserved tags include flat & slash names that the guard blocks for NEW extensions.
    assert!(schedules::INBOUND_TAGS.iter().all(|t| t.contains('/')));
    assert!(
        deprecated_slash_compat::INBOUND_TAGS
            .iter()
            .all(|t| t.contains('/'))
    );
    assert!(validate_lyrel_extension_tag("chat/create").is_err());
    assert!(validate_lyrel_extension_tag("voice_audio_chunk").is_err());
}
