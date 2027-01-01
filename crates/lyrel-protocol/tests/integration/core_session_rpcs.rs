use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use lyrel_protocol::envelope::{
    WsInboundEnvelope, WsOutboundEnvelope, decode_inbound_envelope, decode_outbound_envelope,
};
use lyrel_protocol::session::{
    ALL_CORE_INBOUND_TAGS, ALL_CORE_OUTBOUND_TAGS, SessionDomain, SessionInboundMessage,
    SessionOutboundMessage, agents_timeline, checkout_forge, daemon, decode_session_inbound_json,
    decode_session_inbound_raw, decode_session_outbound_json, decode_session_outbound_raw,
    fs as pfs, projects, sync, terminals, workspaces,
};
use lyrel_protocol::validation::{WireDecodeError, WirePathSegment};
use serde_json::Value;

fn load_fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/paseo_v0224_core_rpcs.json")).unwrap()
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

#[test]
fn core_eight_domains_match_paseo_v0224_wire_tags_exactly() {
    let fixture = load_fixture();
    let domains = fixture["domains"].as_object().unwrap();

    let expected_pairs: [(&str, &[&str], &[&str]); 8] = [
        ("Daemon", daemon::INBOUND_TAGS, daemon::OUTBOUND_TAGS),
        ("Projects", projects::INBOUND_TAGS, projects::OUTBOUND_TAGS),
        (
            "Workspaces",
            workspaces::INBOUND_TAGS,
            workspaces::OUTBOUND_TAGS,
        ),
        (
            "AgentsTimeline",
            agents_timeline::INBOUND_TAGS,
            agents_timeline::OUTBOUND_TAGS,
        ),
        (
            "CheckoutForge",
            checkout_forge::INBOUND_TAGS,
            checkout_forge::OUTBOUND_TAGS,
        ),
        ("Fs", pfs::INBOUND_TAGS, pfs::OUTBOUND_TAGS),
        (
            "Terminals",
            terminals::INBOUND_TAGS,
            terminals::OUTBOUND_TAGS,
        ),
        ("Sync", sync::INBOUND_TAGS, sync::OUTBOUND_TAGS),
    ];

    let mut total_in = 0usize;
    let mut total_out = 0usize;
    for (name, in_tags, out_tags) in expected_pairs {
        let entry = &domains[name];
        let want_in = json_string_set(&entry["inbound_tags"]);
        let want_out = json_string_set(&entry["outbound_tags"]);
        assert_eq!(
            slice_set(in_tags),
            want_in,
            "{name} inbound tags drifted from Paseo v0.22.4 fixture"
        );
        assert_eq!(
            slice_set(out_tags),
            want_out,
            "{name} outbound tags drifted from Paseo v0.22.4 fixture"
        );
        assert_eq!(in_tags.len(), want_in.len(), "{name} duplicate inbound tag");
        assert_eq!(
            out_tags.len(),
            want_out.len(),
            "{name} duplicate outbound tag"
        );
        total_in += in_tags.len();
        total_out += out_tags.len();
    }

    assert_eq!(total_in, 171);
    assert_eq!(total_out, 188);
    assert_eq!(ALL_CORE_INBOUND_TAGS.len(), 171);
    assert_eq!(ALL_CORE_OUTBOUND_TAGS.len(), 188);

    // Only terminal.rename.request is dotted in Terminals inbound.
    let dotted_terminals: Vec<&&str> = terminals::INBOUND_TAGS
        .iter()
        .filter(|t| t.contains('.'))
        .collect();
    assert_eq!(dotted_terminals, vec![&"terminal.rename.request"]);
    assert!(checkout_forge::INBOUND_TAGS.contains(&"diff.unsubscribe.request"));
    assert!(!checkout_forge::OUTBOUND_TAGS.contains(&"diff.unsubscribe.response"));
}

#[test]
fn session_enums_stay_compact_on_stack() {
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
fn two_stage_dispatch_roundtrips_all_eight_core_domains() {
    let fixture = load_fixture();
    let in_samples = fixture["samples"]["inbound"].as_object().unwrap();

    for (name, envelope_value) in in_samples {
        let env_json = serde_json::to_string(envelope_value).unwrap();
        let envelope = decode_inbound_envelope(&env_json).unwrap();
        let WsInboundEnvelope::Session { message } = envelope else {
            panic!("expected session envelope for {name}");
        };
        let decoded = decode_session_inbound_raw(&message)
            .unwrap_or_else(|err| panic!("inbound sample {name} failed: {err}"));
        let expected_tag = envelope_value["message"]["type"].as_str().unwrap();
        assert_eq!(decoded.wire_type(), expected_tag, "sample={name}");

        let reencoded = serde_json::to_string(&decoded).unwrap();
        let redecoded = decode_session_inbound_json(&reencoded)
            .unwrap_or_else(|err| panic!("roundtrip inbound {name} failed: {err}"));
        assert_eq!(redecoded.wire_type(), expected_tag, "roundtrip={name}");
    }

    let out_samples = fixture["samples"]["outbound"].as_object().unwrap();
    for (name, envelope_value) in out_samples {
        let env_json = serde_json::to_string(envelope_value).unwrap();
        let envelope = decode_outbound_envelope(&env_json).unwrap();
        let WsOutboundEnvelope::Session { message } = envelope else {
            panic!("expected session envelope for {name}");
        };
        let decoded = decode_session_outbound_raw(&message)
            .unwrap_or_else(|err| panic!("outbound sample {name} failed: {err}"));
        let expected_tag = envelope_value["message"]["type"].as_str().unwrap();
        assert_eq!(decoded.wire_type(), expected_tag, "sample={name}");

        let reencoded = serde_json::to_string(&decoded).unwrap();
        let redecoded = decode_session_outbound_json(&reencoded)
            .unwrap_or_else(|err| panic!("roundtrip outbound {name} failed: {err}"));
        assert_eq!(redecoded.wire_type(), expected_tag, "roundtrip={name}");
    }

    // Domain classification spot-checks.
    let ping_msg = decode_session_inbound_json(
        &serde_json::to_string(&in_samples["daemon_ping"]["message"]).unwrap(),
    )
    .unwrap();
    assert_eq!(ping_msg.domain(), SessionDomain::Daemon);
    let pong_msg = decode_session_outbound_json(
        &serde_json::to_string(&out_samples["daemon_pong"]["message"]).unwrap(),
    )
    .unwrap();
    assert_eq!(pong_msg.domain(), SessionDomain::Daemon);

    let sync_msg = decode_session_inbound_json(
        &serde_json::to_string(&in_samples["sync_agent_queue_req"]["message"]).unwrap(),
    )
    .unwrap();
    assert_eq!(sync_msg.domain(), SessionDomain::Sync);
    assert_eq!(sync::ARCHIVE_HEAD_LIMIT, 100);
}

#[test]
fn skip_unknown_vec_prunes_unknown_items_and_rejects_malformed_known_items() {
    let fixture = load_fixture();

    // Unknown event subscription string is skipped with recorded index & tag.
    let ev_json =
        serde_json::to_string(&fixture["samples"]["inbound"]["daemon_events_subscribe"]["message"])
            .unwrap();
    let msg = decode_session_inbound_json(&ev_json).unwrap();
    match msg {
        SessionInboundMessage::Daemon(inner) => match *inner {
            daemon::DaemonInbound::SessionEventsSetSubscriptionRequest(req) => {
                assert_eq!(req.events.items().len(), 2);
                assert_eq!(req.events.skipped().len(), 1);
                assert_eq!(req.events.skipped()[0].index, 1);
                assert_eq!(
                    req.events.skipped()[0].tag.as_deref(),
                    Some("future.event.v99")
                );
                assert_eq!(
                    req.events.skipped()[0].path.segments(),
                    &[WirePathSegment::Index(1)]
                );
            }
            other => panic!("unexpected daemon variant: {other:?}"),
        },
        other => panic!("unexpected domain: {other:?}"),
    }

    // Unknown timeline item variant inside FetchAgentTimelineResponse is skipped, keeping neighbors.
    let tl_json = serde_json::to_string(
        &fixture["samples"]["outbound"]["agents_timeline_fetch_resp"]["message"],
    )
    .unwrap();
    let msg = decode_session_outbound_json(&tl_json).unwrap();
    match msg {
        SessionOutboundMessage::AgentsTimeline(inner) => match *inner {
            agents_timeline::AgentsTimelineOutbound::FetchAgentTimelineResponse { payload } => {
                assert_eq!(payload.entries.items().len(), 2);
                assert_eq!(payload.entries.skipped().len(), 1);
                assert_eq!(payload.entries.skipped()[0].index, 1);
                assert_eq!(
                    payload.entries.skipped()[0].tag.as_deref(),
                    Some("future_timeline_item_v99")
                );
            }
            other => panic!("unexpected agents_timeline variant: {other:?}"),
        },
        other => panic!("unexpected domain: {other:?}"),
    }

    // Non-string event entry and malformed known timeline entry are rejected as Malformed.
    let bad_ev =
        serde_json::to_string(&fixture["samples"]["malformed"]["events_malformed_non_string"])
            .unwrap();
    assert!(matches!(
        decode_session_inbound_json(&bad_ev),
        Err(WireDecodeError::Malformed { .. })
    ));

    let bad_tl =
        serde_json::to_string(&fixture["samples"]["malformed"]["timeline_malformed_known_entry"])
            .unwrap();
    assert!(matches!(
        decode_session_outbound_json(&bad_tl),
        Err(WireDecodeError::Malformed { .. })
    ));
}

#[test]
fn unknown_variant_and_malformed_errors_are_distinct() {
    let fixture = load_fixture();
    let malformed = &fixture["samples"]["malformed"];

    let err =
        decode_session_inbound_json(&serde_json::to_string(&malformed["unknown_type"]).unwrap())
            .unwrap_err();
    assert!(matches!(
        err,
        WireDecodeError::UnknownVariant { ref tag, .. } if tag == "future.domain.ping.request"
    ));

    for key in [
        "missing_type",
        "daemon_ping_missing_request_id",
        "terminal_rename_wrong_type",
    ] {
        let err = decode_session_inbound_json(&serde_json::to_string(&malformed[key]).unwrap())
            .unwrap_err();
        assert!(
            matches!(err, WireDecodeError::Malformed { .. }),
            "case={key} got {err:?}"
        );
    }
}

#[test]
fn no_deny_unknown_fields_in_core_session_or_project_config() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let targets = [
        src_dir.join("project_config.rs"),
        src_dir.join("session").join("mod.rs"),
        src_dir.join("session").join("daemon.rs"),
        src_dir.join("session").join("projects.rs"),
        src_dir.join("session").join("workspaces.rs"),
        src_dir.join("session").join("agents_timeline.rs"),
        src_dir.join("session").join("checkout_forge.rs"),
        src_dir.join("session").join("fs.rs"),
        src_dir.join("session").join("terminals.rs"),
        src_dir.join("session").join("sync.rs"),
    ];
    for path in targets {
        let content = fs::read_to_string(&path).unwrap();
        assert!(
            !content.contains("deny_unknown_fields"),
            "forbidden deny_unknown_fields found in {}",
            path.display()
        );
    }
}
