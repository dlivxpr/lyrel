use std::fmt::{self, Write as _};

use lyrel_protocol::daemon::control::{CONTROL_VERSION, ControlEvent, ControlRequest, ReplyOk};
use serde::de::{self, DeserializeOwned, value::StrDeserializer};

#[derive(Debug)]
enum WireProbeError {
    Variants(&'static [&'static str]),
    Unexpected(String),
}

impl fmt::Display for WireProbeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Variants(_) => formatter.write_str("unknown wire tag"),
            Self::Unexpected(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for WireProbeError {}

impl de::Error for WireProbeError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::Unexpected(message.to_string())
    }

    fn unknown_variant(_: &str, expected: &'static [&'static str]) -> Self {
        Self::Variants(expected)
    }
}

fn append_wire_tags<T: DeserializeOwned>(snapshot: &mut String, name: &str) {
    // Serde reports the decoder's accepted wire tags on an unknown tag. This
    // uses the compiled derives, including serde renames, without constructing payloads.
    let input = StrDeserializer::<WireProbeError>::new("__control_abi_unknown_tag__");
    let variants = match T::deserialize(input) {
        Err(WireProbeError::Variants(variants)) => variants,
        Err(error) => panic!("could not obtain {name} wire tags: {error}"),
        Ok(_) => panic!("{name} accepted the unknown control ABI probe tag"),
    };
    let mut variants = variants.to_vec();
    variants.sort_unstable();
    writeln!(snapshot, "{name}").unwrap();
    for variant in variants {
        writeln!(snapshot, "  {variant}").unwrap();
    }
}

#[test]
fn control_wire_variants_match_versioned_snapshot() {
    let expected = include_str!("fixtures/control_wire_tags.txt");
    let mut actual = format!("CONTROL_VERSION {CONTROL_VERSION}\n");
    append_wire_tags::<ControlRequest>(&mut actual, "ControlRequest");
    append_wire_tags::<ReplyOk>(&mut actual, "ReplyOk");
    append_wire_tags::<ControlEvent>(&mut actual, "ControlEvent");
    assert!(
        actual.lines().eq(expected.lines()),
        "Control wire variants must have a new CONTROL_VERSION when their tags change (ADR-0006). \
         After bumping it, record the new snapshot:\n{actual}",
    );
}

#[test]
fn workbench_extensions_preserve_legacy_decoding_and_fail_closed_for_writes() {
    use lyrel_protocol::host::WriteBaseline;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(rename_all = "snake_case")]
    enum LegacyRequest {
        WriteFile { path: String },
        WorkspaceTree { workspace: uuid::Uuid },
    }

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(rename_all = "snake_case")]
    enum LegacyReply {
        Path(String),
    }

    let path = "/a.txt";
    let write = ControlRequest::write_file(path.into());
    let legacy_bytes = br#"{"write_file":{"path":"/a.txt"}}"#;
    assert_eq!(serde_json::to_vec(&write).unwrap(), legacy_bytes);
    assert_eq!(
        serde_json::from_slice::<ControlRequest>(legacy_bytes).unwrap(),
        write
    );
    assert_eq!(
        serde_json::from_slice::<LegacyRequest>(legacy_bytes).unwrap(),
        LegacyRequest::WriteFile { path: path.into() }
    );

    let conditional = ControlRequest::write_document(path.into(), WriteBaseline::Missing);
    let encoded = serde_json::to_vec(&conditional).unwrap();
    assert_eq!(
        serde_json::from_slice::<ControlRequest>(&encoded).unwrap(),
        conditional
    );
    assert!(
        serde_json::from_slice::<LegacyRequest>(&encoded)
            .unwrap_err()
            .to_string()
            .contains("missing field `path`")
    );

    let workspace = uuid::Uuid::nil();
    let id = workspace.to_string().parse().unwrap();
    let tree = ControlRequest::workspace_tree(id);
    let legacy_bytes = format!(r#"{{"workspace_tree":{{"workspace":"{workspace}"}}}}"#);
    assert_eq!(serde_json::to_vec(&tree).unwrap(), legacy_bytes.as_bytes());
    assert_eq!(
        serde_json::from_str::<ControlRequest>(&legacy_bytes).unwrap(),
        tree
    );

    let layout = ControlRequest::workbench_layout(id);
    let encoded = serde_json::to_vec(&layout).unwrap();
    assert_eq!(
        serde_json::from_slice::<LegacyRequest>(&encoded).unwrap(),
        LegacyRequest::WorkspaceTree { workspace }
    );
    assert_eq!(
        serde_json::from_slice::<ControlRequest>(&encoded).unwrap(),
        layout
    );

    let receipt = lyrel_protocol::core::machine::workbench::WorkbenchReceipt {
        result: lyrel_protocol::core::machine::workbench::WorkbenchResult::Applied,
        revision: 3,
    };
    let receipt = serde_json::to_string(&receipt).unwrap();
    let encoded = serde_json::to_vec(&ReplyOk::Path(receipt.clone())).unwrap();
    assert_eq!(
        serde_json::from_slice::<LegacyReply>(&encoded).unwrap(),
        LegacyReply::Path(receipt)
    );
}
