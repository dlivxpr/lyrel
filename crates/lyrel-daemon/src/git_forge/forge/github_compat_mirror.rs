//! Legacy `status.github` compatibility mirror populated exclusively for GitHub repositories.
// COMPAT(statusGithub): remove after 2027-01-17.

use serde_json::json;

use super::ForgeStatusPayload;

/// Populates `status.github` compatibility mirror when `status.forge == "github"`, and clears it
/// for all other **Forge** brands.
// COMPAT(statusGithub): remove after 2027-01-17.
pub fn attach_github_compat_mirror(status: &mut ForgeStatusPayload) {
    if status.forge.as_deref() == Some("github") {
        let mirror = json!({
            "host": status.host,
            "repository": status.repository,
            "forgeWeb": status.forge_web,
            "authenticated": status.authenticated,
            "pullRequest": status.pull_request,
            "error": status.error,
        });
        status.github = Some(mirror);
    } else {
        status.github = None;
    }
}
