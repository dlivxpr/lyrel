use lyrel_protocol::project_config::{
    LEGACY_PROJECT_CONFIG_FILENAME, MAX_PROJECT_CONFIG_BYTES, MAX_TIMER_DELAY_MS,
    PROJECT_CONFIG_FILENAME, ProjectConfigRevision, ProjectConfigRpcError, ProjectConfigWire,
    ServicePortAllocation, StringOrVec, project_config_filenames,
};
use serde_json::{Value, json};

fn load_fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/paseo_v0224_project_config.json")).unwrap()
}

#[test]
fn project_config_constants_prefer_lyrel_json_and_fallback_to_paseo_json() {
    assert_eq!(PROJECT_CONFIG_FILENAME, "lyrel.json");
    assert_eq!(LEGACY_PROJECT_CONFIG_FILENAME, "paseo.json");
    assert_eq!(project_config_filenames(), ["lyrel.json", "paseo.json"]);
    assert_eq!(MAX_PROJECT_CONFIG_BYTES, 256 * 1024);
    assert_eq!(MAX_TIMER_DELAY_MS, 2_147_483_647);
}

#[test]
fn wire_preserves_unknown_keys_and_raw_string_or_vec_losslessly() {
    let fixture = load_fixture();
    let wire: ProjectConfigWire = serde_json::from_value(fixture["valid_full"].clone()).unwrap();

    // Unknown top-level and nested keys are preserved verbatim.
    assert_eq!(wire.extra["customExtension"], json!({ "enabled": true }));
    let worktree = wire.worktree.as_ref().unwrap().as_object().unwrap();
    assert_eq!(worktree.extra["futureWorktreeFlag"], json!(42));

    // Raw StringOrVec shape stays intact before normalization.
    assert!(matches!(
        worktree.setup,
        Some(StringOrVec::String(ref s)) if s == "npm install"
    ));
    assert!(matches!(
        worktree.teardown,
        Some(StringOrVec::Vec(ref items)) if items.len() == 2
    ));

    // Lossless round-trip retains legacy agentTitle and unknown fields.
    let reencoded = serde_json::to_value(&wire).unwrap();
    assert_eq!(reencoded["customExtension"], json!({ "enabled": true }));
    assert_eq!(reencoded["worktree"]["futureWorktreeFlag"], json!(42));
    assert_eq!(reencoded["worktree"]["setup"], json!("npm install"));
    assert_eq!(
        reencoded["metadataGeneration"]["agentTitle"]["instructions"],
        json!("Legacy agent title prompt")
    );

    // Normalization converts StringOrVec to Vec<String>, trims blank lines, keeps valid ports.
    let (norm, warnings) = wire.normalize();
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    let wt = norm.worktree.unwrap();
    assert_eq!(wt.setup, vec!["npm install"]);
    assert_eq!(wt.teardown, vec!["npm run cleanup"]);
    assert_eq!(wt.teardown_timeout_ms, Some(15_000));
    assert_eq!(
        wt.service_ports,
        Some(ServicePortAllocation {
            range: Some("3000-3010".to_owned()),
            port_script: None,
        })
    );
    assert_eq!(wt.extra["futureWorktreeFlag"], json!(42));
    assert_eq!(norm.extra["customExtension"], json!({ "enabled": true }));
    assert!(norm.scripts.contains_key("dev"));
    assert_eq!(
        norm.metadata_generation
            .as_ref()
            .unwrap()
            .title
            .as_ref()
            .unwrap()
            .instructions
            .as_deref(),
        Some("Keep it short")
    );
}

#[test]
fn normalize_soft_degrades_single_corrupt_fields_with_structured_warnings() {
    let fixture = load_fixture();

    // teardownTimeoutMs > MAX_TIMER_DELAY_MS drops only the timeout, keeping setup/teardown.
    let wire: ProjectConfigWire =
        serde_json::from_value(fixture["bad_timeout_over_max"].clone()).unwrap();
    let (norm, warnings) = wire.normalize();
    let wt = norm.worktree.unwrap();
    assert_eq!(wt.setup, vec!["echo setup"]);
    assert_eq!(wt.teardown, vec!["echo teardown"]);
    assert_eq!(wt.teardown_timeout_ms, None);
    assert!(
        warnings
            .iter()
            .any(|w| w.path == "worktree.teardownTimeoutMs"),
        "expected warning for teardownTimeoutMs, got {warnings:?}"
    );

    // Wrong type for teardownTimeoutMs also soft-degrades cleanly.
    let wire: ProjectConfigWire =
        serde_json::from_value(fixture["bad_timeout_string"].clone()).unwrap();
    let (norm, warnings) = wire.normalize();
    let wt = norm.worktree.unwrap();
    assert_eq!(wt.setup, vec!["echo ok"]);
    assert_eq!(wt.teardown_timeout_ms, None);
    assert!(
        warnings
            .iter()
            .any(|w| w.path == "worktree.teardownTimeoutMs")
    );

    // Invalid servicePorts variants emit warnings and degrade to None.
    for key in [
        "bad_service_ports_zero",
        "bad_service_ports_reversed",
        "bad_service_ports_over_65535",
        "bad_service_ports_empty",
    ] {
        let wire: ProjectConfigWire = serde_json::from_value(fixture[key].clone()).unwrap();
        let (norm, warnings) = wire.normalize();
        assert_eq!(norm.worktree.unwrap().service_ports, None, "case={key}");
        assert!(
            warnings.iter().any(|w| w.path == "worktree.servicePorts"),
            "case={key} warnings={warnings:?}"
        );
    }

    // Valid portScript is accepted and trimmed.
    let wire: ProjectConfigWire =
        serde_json::from_value(fixture["valid_service_ports_script"].clone()).unwrap();
    let (norm, warnings) = wire.normalize();
    assert!(warnings.is_empty());
    assert_eq!(
        norm.worktree.unwrap().service_ports,
        Some(ServicePortAllocation {
            range: None,
            port_script: Some("./scripts/alloc-port.sh".to_owned()),
        })
    );

    // Partial corrupt scripts and mixed setup entries retain valid neighbors.
    let wire: ProjectConfigWire =
        serde_json::from_value(fixture["partial_corrupt_scripts_and_worktree"].clone()).unwrap();
    let (norm, warnings) = wire.normalize();
    assert_eq!(norm.worktree.unwrap().setup, vec!["npm ci"]);
    assert!(norm.scripts.contains_key("good"));
    assert!(!norm.scripts.contains_key("bad"));
    assert!(warnings.iter().any(|w| w.path == "scripts.bad"));
    assert!(warnings.iter().any(|w| w.path == "worktree.setup[1]"));

    // Completely wrong worktree / scripts container shapes degrade without rejecting the config.
    let wire: ProjectConfigWire =
        serde_json::from_value(fixture["corrupt_worktree_root"].clone()).unwrap();
    let (norm, warnings) = wire.normalize();
    assert!(norm.worktree.is_none());
    assert!(norm.scripts.is_empty());
    assert!(warnings.iter().any(|w| w.path == "worktree"));
    assert!(warnings.iter().any(|w| w.path == "scripts"));
}

#[test]
fn project_config_rpc_errors_roundtrip_all_variants() {
    let fixture = load_fixture();
    let errors = &fixture["rpc_errors"];

    let not_found: ProjectConfigRpcError =
        serde_json::from_value(errors["project_not_found"].clone()).unwrap();
    assert_eq!(not_found, ProjectConfigRpcError::ProjectNotFound);
    assert_eq!(
        serde_json::to_value(&not_found).unwrap(),
        errors["project_not_found"]
    );

    let invalid: ProjectConfigRpcError =
        serde_json::from_value(errors["invalid_project_config"].clone()).unwrap();
    assert_eq!(invalid, ProjectConfigRpcError::InvalidProjectConfig);

    let stale: ProjectConfigRpcError =
        serde_json::from_value(errors["stale_with_revision"].clone()).unwrap();
    assert_eq!(
        stale,
        ProjectConfigRpcError::StaleProjectConfig {
            current_revision: Some(ProjectConfigRevision {
                mtime_ms: 1_735_200_000_123.5,
                size: 512,
            })
        }
    );
    assert_eq!(
        serde_json::to_value(&stale).unwrap(),
        errors["stale_with_revision"]
    );

    let stale_null: ProjectConfigRpcError =
        serde_json::from_value(errors["stale_null_revision"].clone()).unwrap();
    assert_eq!(
        stale_null,
        ProjectConfigRpcError::StaleProjectConfig {
            current_revision: None
        }
    );

    let write_failed: ProjectConfigRpcError =
        serde_json::from_value(errors["write_failed"].clone()).unwrap();
    assert_eq!(write_failed, ProjectConfigRpcError::WriteFailed);
}
