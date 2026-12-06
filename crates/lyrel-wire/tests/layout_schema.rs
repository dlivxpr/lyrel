use lyrel_wire::layout::{
    ComponentMount, DiagnosticSeverity, NativeComponentId, SHELL_LAYOUT_SCHEMA_VERSION,
    ShellLayout, ShellRegionId, layout_json_schema, validate_layout_str,
};

#[test]
fn builtin_default_layout_roundtrips_and_validates() {
    let default_layout = ShellLayout::builtin_default();
    assert_eq!(default_layout.schema_version, SHELL_LAYOUT_SCHEMA_VERSION);
    assert_eq!(default_layout.name, "default");

    let json = serde_json::to_string_pretty(&default_layout).expect("serialize default layout");
    let (parsed, report) = validate_layout_str(&json);
    assert!(report.valid, "diagnostics: {:?}", report.diagnostics);
    assert!(report.diagnostics.is_empty());
    let parsed = parsed.expect("valid layout produces parsed ShellLayout");
    assert_eq!(parsed, default_layout);

    // Default horizontal workspace order: sidebar -> canvas -> right_panel
    assert_eq!(
        parsed.workspace_region_order(),
        vec![
            ShellRegionId::Sidebar,
            ShellRegionId::Canvas,
            ShellRegionId::RightPanel,
        ]
    );
}

#[test]
fn custom_layout_supports_reordering_sizing_visibility_and_plugin_slots() {
    let raw = r#"{
        "schema_version": 1,
        "name": "agent-focus",
        "regions": {
            "titlebar": {
                "visible": true,
                "order": 0,
                "slots": [
                    { "id": "tb", "component": "native.titlebar", "visible": true, "order": 0 }
                ]
            },
            "sidebar": {
                "visible": true,
                "order": 2,
                "size": { "px": 280, "min_px": 200, "max_px": 420 },
                "slots": [
                    { "id": "sb", "component": "native.sidebar", "visible": true, "order": 0 },
                    { "id": "sb-plugin", "component": "plugin:inbox-viewer:sidebar-list", "visible": true, "order": 1 }
                ]
            },
            "canvas": {
                "visible": true,
                "order": 0,
                "slots": [
                    { "id": "cv", "component": "native.canvas", "visible": true, "order": 0 }
                ]
            },
            "right_panel": {
                "visible": false,
                "order": 1,
                "size": { "px": 360, "min_px": 240, "max_px": 600 },
                "slots": [
                    { "id": "rp", "component": "native.right_panel", "visible": true, "order": 0 }
                ]
            },
            "statusbar": {
                "visible": false,
                "order": 2,
                "slots": [
                    { "id": "st", "component": "native.statusbar", "visible": true, "order": 0 }
                ]
            }
        }
    }"#;

    let (parsed, report) = validate_layout_str(raw);
    assert!(report.valid, "diagnostics: {:?}", report.diagnostics);
    let layout = parsed.expect("valid custom layout");
    assert_eq!(layout.name, "agent-focus");
    assert!(!layout.region(ShellRegionId::Statusbar).visible);
    assert!(!layout.region(ShellRegionId::RightPanel).visible);
    assert_eq!(
        layout.workspace_region_order(),
        vec![
            ShellRegionId::Canvas,
            ShellRegionId::RightPanel,
            ShellRegionId::Sidebar,
        ]
    );
    let sidebar = layout.region(ShellRegionId::Sidebar);
    assert_eq!(sidebar.size.as_ref().and_then(|s| s.px), Some(280.0));
    assert_eq!(sidebar.slots.len(), 2);
    assert_eq!(
        sidebar.slots[0].parsed_component().unwrap(),
        ComponentMount::Native(NativeComponentId::Sidebar)
    );
    assert_eq!(
        sidebar.slots[1].parsed_component().unwrap(),
        ComponentMount::Plugin {
            plugin_id: "inbox-viewer".into(),
            panel_id: "sidebar-list".into(),
        }
    );
}

#[test]
fn invalid_json_syntax_reports_structured_diagnostic() {
    let (parsed, report) = validate_layout_str("{ not valid json");
    assert!(parsed.is_none());
    assert!(!report.valid);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].code, "E_JSON_SYNTAX");
    assert_eq!(report.diagnostics[0].severity, DiagnosticSeverity::Error);
}

#[test]
fn validator_catches_schema_region_component_size_and_duplicate_slot_errors() {
    let raw = r#"{
        "schema_version": 99,
        "name": "",
        "regions": {
            "unknown_zone": { "visible": true, "slots": [] },
            "canvas": {
                "visible": false,
                "slots": [
                    { "id": "dup", "component": "native.statusbar" }
                ]
            },
            "sidebar": {
                "visible": true,
                "size": { "px": -10, "min_px": 400, "max_px": 200 },
                "slots": [
                    { "id": "dup", "component": "bogus.widget" }
                ]
            }
        }
    }"#;

    let (parsed, report) = validate_layout_str(raw);
    assert!(parsed.is_none());
    assert!(!report.valid);

    let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert!(codes.contains(&"E_SCHEMA_VERSION"), "codes: {codes:?}");
    assert!(codes.contains(&"E_EMPTY_NAME"), "codes: {codes:?}");
    assert!(codes.contains(&"E_UNKNOWN_REGION"), "codes: {codes:?}");
    assert!(codes.contains(&"E_CANVAS_HIDDEN"), "codes: {codes:?}");
    assert!(
        codes.contains(&"E_WRONG_REGION_COMPONENT"),
        "codes: {codes:?}"
    );
    assert!(codes.contains(&"E_UNKNOWN_COMPONENT"), "codes: {codes:?}");
    assert!(codes.contains(&"E_DUPLICATE_SLOT_ID"), "codes: {codes:?}");
    assert!(codes.contains(&"E_INVALID_SIZE"), "codes: {codes:?}");
}

#[test]
fn json_schema_describes_all_five_shell_regions() {
    let schema = layout_json_schema();
    let regions = schema["properties"]["regions"]["properties"]
        .as_object()
        .expect("regions properties object");
    for key in ["titlebar", "sidebar", "canvas", "right_panel", "statusbar"] {
        assert!(regions.contains_key(key), "schema missing region {key}");
    }
}
