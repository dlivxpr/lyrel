//! Static, zero-OS-dependency, `wasm32`-clean manifest describing the five supported Forges.
//!
//! Declares brand identity, **Change request** terminology (`PR`/`MR`, `#`/`!`), icon kind,
//! CLI sign-in recipe, and known cloud hosts for `github`, `gitlab`, `gitea`, `forgejo`, and
//! `codeberg`.

use serde::Serialize;

/// CLI sign-in recipe for authenticating against a **Forge** host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeSignInRecipe {
    /// Executable name of the companion CLI (`gh`, `glab`, or `tea`).
    pub cli: &'static str,
    /// Subcommand arguments used to initiate interactive sign-in.
    pub login_args: &'static [&'static str],
    /// CLI flag accepting a self-hosted **Forge** hostname or URL.
    pub host_flag: &'static str,
    /// Human-readable command hint shown in authentication guidance.
    pub command_hint: &'static str,
}

/// Static metadata entry for one supported **Forge** brand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeDefinition {
    /// Canonical lowercase brand identifier (`github`, `gitlab`, `gitea`, `forgejo`, `codeberg`).
    pub id: &'static str,
    /// Human-facing brand display name.
    pub display_name: &'static str,
    /// Backend adapter family (`github`, `gitlab`, or `gitea`).
    pub adapter_family: &'static str,
    /// Short **Change request** abbreviation (`PR` or `MR`).
    pub change_request_abbrev: &'static str,
    /// Full lowercase **Change request** noun (`pull request` or `merge request`).
    pub change_request_noun: &'static str,
    /// Prefix used before **Change request** numbers (`#` or `!`).
    pub change_request_number_prefix: &'static str,
    /// Prefix used before issue numbers (`#`).
    pub issue_number_prefix: &'static str,
    /// Icon identifier consumed by client icon registries.
    pub icon_kind: &'static str,
    /// Companion CLI sign-in recipe.
    pub sign_in: ForgeSignInRecipe,
    /// Known first-party cloud hostnames safe for default communication without local CLI login.
    pub cloud_hosts: &'static [&'static str],
}

/// Static manifest of all five supported **Forge** brands.
pub const FORGE_DEFINITIONS: &[ForgeDefinition] = &[
    ForgeDefinition {
        id: "github",
        display_name: "GitHub",
        adapter_family: "github",
        change_request_abbrev: "PR",
        change_request_noun: "pull request",
        change_request_number_prefix: "#",
        issue_number_prefix: "#",
        icon_kind: "github",
        sign_in: ForgeSignInRecipe {
            cli: "gh",
            login_args: &["auth", "login"],
            host_flag: "--hostname",
            command_hint: "gh auth login",
        },
        cloud_hosts: &["github.com", "www.github.com"],
    },
    ForgeDefinition {
        id: "gitlab",
        display_name: "GitLab",
        adapter_family: "gitlab",
        change_request_abbrev: "MR",
        change_request_noun: "merge request",
        change_request_number_prefix: "!",
        issue_number_prefix: "#",
        icon_kind: "gitlab",
        sign_in: ForgeSignInRecipe {
            cli: "glab",
            login_args: &["auth", "login"],
            host_flag: "--hostname",
            command_hint: "glab auth login",
        },
        cloud_hosts: &["gitlab.com"],
    },
    ForgeDefinition {
        id: "gitea",
        display_name: "Gitea",
        adapter_family: "gitea",
        change_request_abbrev: "PR",
        change_request_noun: "pull request",
        change_request_number_prefix: "#",
        issue_number_prefix: "#",
        icon_kind: "gitea",
        sign_in: ForgeSignInRecipe {
            cli: "tea",
            login_args: &["login", "add"],
            host_flag: "--url",
            command_hint: "tea login add",
        },
        cloud_hosts: &["gitea.com"],
    },
    ForgeDefinition {
        id: "forgejo",
        display_name: "Forgejo",
        adapter_family: "gitea",
        change_request_abbrev: "PR",
        change_request_noun: "pull request",
        change_request_number_prefix: "#",
        issue_number_prefix: "#",
        icon_kind: "forgejo",
        sign_in: ForgeSignInRecipe {
            cli: "tea",
            login_args: &["login", "add"],
            host_flag: "--url",
            command_hint: "tea login add",
        },
        cloud_hosts: &["next.forgejo.org"],
    },
    ForgeDefinition {
        id: "codeberg",
        display_name: "Codeberg",
        adapter_family: "gitea",
        change_request_abbrev: "PR",
        change_request_noun: "pull request",
        change_request_number_prefix: "#",
        issue_number_prefix: "#",
        icon_kind: "codeberg",
        sign_in: ForgeSignInRecipe {
            cli: "tea",
            login_args: &["login", "add"],
            host_flag: "--url",
            command_hint: "tea login add",
        },
        cloud_hosts: &["codeberg.org"],
    },
];

/// Looks up a **Forge** definition by brand identifier (case-insensitive).
pub fn forge_definition(id: &str) -> Option<&'static ForgeDefinition> {
    FORGE_DEFINITIONS
        .iter()
        .find(|def| def.id.eq_ignore_ascii_case(id.trim()))
}

/// Looks up a **Forge** definition matching a known cloud hostname (strips optional port & trailing dot).
pub fn forge_definition_by_cloud_host(host: &str) -> Option<&'static ForgeDefinition> {
    let trimmed = host.trim().trim_end_matches('.');
    let without_port = match trimmed.rsplit_once(':') {
        Some((h, port)) if !h.contains(']') && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => trimmed,
    };
    let lower = without_port.to_ascii_lowercase();
    FORGE_DEFINITIONS.iter().find(|def| {
        def.cloud_hosts
            .iter()
            .any(|cloud| cloud.eq_ignore_ascii_case(&lower))
    })
}

/// Formats a **Change request** reference using the brand's manifest prefix (`#123` or `!123`).
pub fn format_change_request_ref(forge_id: &str, number: u64) -> String {
    let prefix = forge_definition(forge_id)
        .map(|d| d.change_request_number_prefix)
        .unwrap_or("#");
    format!("{prefix}{number}")
}
