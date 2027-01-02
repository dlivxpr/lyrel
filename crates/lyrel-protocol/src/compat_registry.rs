//! Canonical compatibility shim expiry registry for retained Paseo `v0.22.4` markers.
//!
//! Tracks `COMPAT(...)` markers retained for mixed-version interoperability alongside
//! their target removal dates (`YYYY-MM-DD`).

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
