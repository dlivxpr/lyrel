//! Compatibility shim registry and extension wire-tag naming guard.
//!
//! Tracks canonical `COMPAT(...)` markers retained from Paseo `v0.22.4` with their
//! agreed removal dates, and enforces dotted naming for all future Lyrel-owned
//! Session RPC extension tags.

/// One canonical compatibility marker and its target removal date (`YYYY-MM-DD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatEntry {
    /// Exact marker identifier used in `COMPAT(<marker>)` source comments.
    pub marker: &'static str,
    /// ISO-8601 expiry date (`YYYY-MM-DD`) after which the shim may be removed.
    pub remove_after: &'static str,
}

/// Canonical registry of retained Paseo `v0.22.4` compatibility shims audited by tests.
pub const COMPAT_REGISTRY: &[CompatEntry] = &[
    CompatEntry {
        marker: "projectMetadataAgentTitle",
        remove_after: "2026-12-16",
    },
    // COMPAT(worktreeCli): CLI alias retained from Paseo v0.22.4, remove after 2027-01-17.
    CompatEntry {
        marker: "worktreeCli",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "scheduleEveryMs",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "checkoutForgeSetAutoMerge",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "checkoutGithubSetAutoMerge",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "githubCheckDetails",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "forgeCheckDetails",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "forgeSearch",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "forgeProviders",
        remove_after: "2027-01-17",
    },
    CompatEntry {
        marker: "speechSettings",
        remove_after: "2027-04-18",
    },
    CompatEntry {
        marker: "legacyExternalMcpPath",
        remove_after: "2027-06-14",
    },
    CompatEntry {
        marker: "mcpServer",
        remove_after: "2027-06-14",
    },
    CompatEntry {
        marker: "mcpServerOAuth",
        remove_after: "2027-06-14",
    },
];

/// Validates a future Lyrel-owned Session RPC extension tag.
///
/// New extension tags must use lowercase dotted naming under the `lyrel.` namespace
/// with at least 4 non-empty segments (e.g. `lyrel.<domain>.<action>.request`),
/// forbidding legacy flat `snake_case` and slash (`a/b`) naming styles.
pub fn validate_lyrel_extension_tag(tag: &str) -> Result<(), &'static str> {
    if tag.contains('/') {
        return Err("extension tags must use dotted naming, not slash separators");
    }
    if !tag.starts_with("lyrel.") {
        return Err("extension tags must start with 'lyrel.' namespace prefix");
    }
    let segments: Vec<&str> = tag.split('.').collect();
    if segments.len() < 4 {
        return Err("extension tags must have at least 4 dot-separated segments");
    }
    for segment in segments {
        if segment.is_empty() {
            return Err("extension tag segments must be non-empty");
        }
        let valid_chars = segment
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !valid_chars {
            return Err("extension tag segments must use lowercase ASCII, digits, or '_'");
        }
    }
    Ok(())
}
