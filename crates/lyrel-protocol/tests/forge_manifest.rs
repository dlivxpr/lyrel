use std::collections::BTreeSet;

use lyrel_protocol::forge_manifest::{
    FORGE_DEFINITIONS, forge_definition, forge_definition_by_cloud_host, format_change_request_ref,
};

#[test]
fn forge_manifest_declares_all_five_brands_with_exact_metadata() {
    assert_eq!(FORGE_DEFINITIONS.len(), 5);

    let ids: BTreeSet<&str> = FORGE_DEFINITIONS.iter().map(|d| d.id).collect();
    let expected: BTreeSet<&str> = ["github", "gitlab", "gitea", "forgejo", "codeberg"]
        .into_iter()
        .collect();
    assert_eq!(ids, expected);

    // GitHub
    let gh = forge_definition("github").expect("github manifest entry");
    assert_eq!(gh.display_name, "GitHub");
    assert_eq!(gh.adapter_family, "github");
    assert_eq!(gh.change_request_abbrev, "PR");
    assert_eq!(gh.change_request_noun, "pull request");
    assert_eq!(gh.change_request_number_prefix, "#");
    assert_eq!(gh.issue_number_prefix, "#");
    assert_eq!(gh.icon_kind, "github");
    assert_eq!(gh.sign_in.cli, "gh");
    assert!(gh.cloud_hosts.contains(&"github.com"));

    // GitLab uses MR and `!` prefix for change requests while keeping `#` for issues.
    let gl = forge_definition("gitlab").expect("gitlab manifest entry");
    assert_eq!(gl.display_name, "GitLab");
    assert_eq!(gl.adapter_family, "gitlab");
    assert_eq!(gl.change_request_abbrev, "MR");
    assert_eq!(gl.change_request_noun, "merge request");
    assert_eq!(gl.change_request_number_prefix, "!");
    assert_eq!(gl.issue_number_prefix, "#");
    assert_eq!(gl.icon_kind, "gitlab");
    assert_eq!(gl.sign_in.cli, "glab");
    assert!(gl.cloud_hosts.contains(&"gitlab.com"));

    // Gitea / Forgejo / Codeberg share the `gitea` adapter family and `tea` CLI.
    for (id, name, cloud_host) in [
        ("gitea", "Gitea", "gitea.com"),
        ("forgejo", "Forgejo", "next.forgejo.org"),
        ("codeberg", "Codeberg", "codeberg.org"),
    ] {
        let def = forge_definition(id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(def.display_name, name);
        assert_eq!(def.adapter_family, "gitea");
        assert_eq!(def.change_request_abbrev, "PR");
        assert_eq!(def.change_request_noun, "pull request");
        assert_eq!(def.change_request_number_prefix, "#");
        assert_eq!(def.issue_number_prefix, "#");
        assert_eq!(def.icon_kind, id);
        assert_eq!(def.sign_in.cli, "tea");
        assert!(def.cloud_hosts.contains(&cloud_host));
        assert!(!def.sign_in.login_args.is_empty());
        assert!(!def.sign_in.host_flag.is_empty());
        assert!(!def.sign_in.command_hint.is_empty());
    }
}

#[test]
fn forge_manifest_lookup_cloud_hosts_and_ref_formatting_and_json_contract() {
    assert_eq!(forge_definition("GitLab").map(|d| d.id), Some("gitlab"));
    assert_eq!(forge_definition("unknown"), None);

    assert_eq!(
        forge_definition_by_cloud_host("GITHUB.COM:443").map(|d| d.id),
        Some("github")
    );
    assert_eq!(
        forge_definition_by_cloud_host("gitlab.com.").map(|d| d.id),
        Some("gitlab")
    );
    assert_eq!(
        forge_definition_by_cloud_host("codeberg.org").map(|d| d.id),
        Some("codeberg")
    );
    assert_eq!(forge_definition_by_cloud_host("git.internal.corp"), None);

    assert_eq!(format_change_request_ref("github", 42), "#42");
    assert_eq!(format_change_request_ref("gitlab", 42), "!42");
    assert_eq!(format_change_request_ref("gitea", 7), "#7");
    assert_eq!(format_change_request_ref("forgejo", 9), "#9");
    assert_eq!(format_change_request_ref("codeberg", 13), "#13");

    let json = serde_json::to_value(FORGE_DEFINITIONS).expect("serialize FORGE_DEFINITIONS");
    let first = &json[0];
    for key in [
        "id",
        "displayName",
        "adapterFamily",
        "changeRequestAbbrev",
        "changeRequestNoun",
        "changeRequestNumberPrefix",
        "issueNumberPrefix",
        "iconKind",
        "signIn",
        "cloudHosts",
    ] {
        assert!(first.get(key).is_some(), "missing camelCase key '{key}'");
    }
}
