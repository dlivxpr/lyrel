//! OpenCode major version parsing, `v2 >= 2.0.10` runtime gate, and `2.0.29+`
//! `permission.assert` capability gate.

use serde::{Deserialize, Serialize};

use crate::agent_types::AgentProviderError;

/// Stable error code returned when OpenCode v2 is older than `2.0.10` or major version is unsupported.
pub const ERR_OPENCODE_VERSION_UNSUPPORTED: &str = "opencode_version_unsupported";

/// Stable error code returned when MCP tool creation is attempted on OpenCode v2 `< 2.0.29`.
pub const ERR_OPENCODE_PERMISSION_ASSERT_UNSUPPORTED: &str =
    "opencode_permission_assert_unsupported";

/// Minimum supported OpenCode v2 semantic version (`2.0.10`).
pub const MIN_OPENCODE_V2_VERSION: (u64, u64, u64) = (2, 0, 10);

/// Minimum OpenCode v2 version supporting `permission.assert` for session MCP tool creation (`2.0.29`).
pub const MIN_OPENCODE_PERMISSION_ASSERT_VERSION: (u64, u64, u64) = (2, 0, 29);

/// Selected runtime protocol family for OpenCode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenCodeRuntimeKind {
    /// Legacy OpenCode v1 server API.
    V1,
    /// OpenCode v2 server API (`>= 2.0.10`).
    V2,
}

/// Parsed semantic version extracted from CLI `--version` or HTTP health/config responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCodeVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease: Option<String>,
    pub raw: String,
}

impl OpenCodeVersion {
    /// Compares strictly against a release numeric minimum tuple following SemVer 2.0.0
    /// prerelease precedence (`2.0.10-rc.1 < 2.0.10`, `2.0.29-rc.1 < 2.0.29`).
    pub fn is_at_least(&self, min: (u64, u64, u64)) -> bool {
        match (self.major, self.minor, self.patch).cmp(&min) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => self.prerelease.is_none(),
        }
    }

    /// Formats the normalized `major.minor.patch` triplet.
    pub fn triplet(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Compatibility policy derived from a probed [`OpenCodeVersion`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCodeVersionPolicy {
    pub version: OpenCodeVersion,
    pub runtime_kind: OpenCodeRuntimeKind,
    /// `true` only for OpenCode v2 `>= 2.0.29`.
    pub supports_permission_assert: bool,
    /// `true` for OpenCode v2 `>= 2.0.29`, where scoped `session-mcp` tools are safely gated.
    pub supports_session_mcp: bool,
}

/// Extracts and parses the first semantic version (`[v]MAJOR.MINOR[.PATCH][-pre][+build]`) from `raw`.
pub fn parse_opencode_version(raw: &str) -> Result<OpenCodeVersion, AgentProviderError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AgentProviderError::Other {
            code: ERR_OPENCODE_VERSION_UNSUPPORTED,
            message: "OpenCode version string is empty".to_owned(),
        });
    }

    for token in trimmed.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let cleaned = token
            .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\''))
            .strip_prefix('v')
            .or_else(|| {
                token
                    .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\''))
                    .strip_prefix('V')
            })
            .unwrap_or_else(|| {
                token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\''))
            });

        if let Some(version) = parse_semver_token(cleaned, trimmed) {
            return Ok(version);
        }
    }

    Err(AgentProviderError::Other {
        code: ERR_OPENCODE_VERSION_UNSUPPORTED,
        message: format!("Unable to parse OpenCode version from '{trimmed}'"),
    })
}

fn parse_semver_token(token: &str, raw: &str) -> Option<OpenCodeVersion> {
    // Strip optional build metadata (+...).
    let no_build = token.split('+').next()?;
    // Split optional prerelease (-...).
    let (core, prerelease) = match no_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_owned())),
        Some((c, _)) => (c, None),
        None => (no_build, None),
    };

    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }

    Some(OpenCodeVersion {
        major,
        minor,
        patch,
        prerelease,
        raw: raw.to_owned(),
    })
}

/// Evaluates runtime support and feature gates for a probed [`OpenCodeVersion`]:
/// - Major version `1` -> [`OpenCodeRuntimeKind::V1`] (accepted, no v2 `permission.assert`).
/// - Major version `2` with version `< 2.0.10` -> rejected (`opencode_version_unsupported`).
/// - Major version `2` with version `>= 2.0.10` -> [`OpenCodeRuntimeKind::V2`];
///   `permission.assert` and scoped `session-mcp` tool creation require `>= 2.0.29`.
/// - Any other major version -> rejected (`opencode_version_unsupported`).
pub fn evaluate_opencode_version(
    version: &OpenCodeVersion,
) -> Result<OpenCodeVersionPolicy, AgentProviderError> {
    match version.major {
        1 => Ok(OpenCodeVersionPolicy {
            version: version.clone(),
            runtime_kind: OpenCodeRuntimeKind::V1,
            supports_permission_assert: false,
            supports_session_mcp: false,
        }),
        2 => {
            if !version.is_at_least(MIN_OPENCODE_V2_VERSION) {
                return Err(AgentProviderError::Other {
                    code: ERR_OPENCODE_VERSION_UNSUPPORTED,
                    message: format!(
                        "OpenCode v2 {} is unsupported; minimum required version is {}.{}.{}",
                        version.triplet(),
                        MIN_OPENCODE_V2_VERSION.0,
                        MIN_OPENCODE_V2_VERSION.1,
                        MIN_OPENCODE_V2_VERSION.2
                    ),
                });
            }
            let has_permission_assert = version.is_at_least(MIN_OPENCODE_PERMISSION_ASSERT_VERSION);
            Ok(OpenCodeVersionPolicy {
                version: version.clone(),
                runtime_kind: OpenCodeRuntimeKind::V2,
                supports_permission_assert: has_permission_assert,
                supports_session_mcp: has_permission_assert,
            })
        }
        other => Err(AgentProviderError::Other {
            code: ERR_OPENCODE_VERSION_UNSUPPORTED,
            message: format!(
                "OpenCode major version {other} ({}) is unsupported; expected v1 or v2 >= 2.0.10",
                version.triplet()
            ),
        }),
    }
}

/// Enforces the `2.0.29+` `permission.assert` gate before creating scoped `session-mcp` tools.
pub fn require_permission_assert(policy: &OpenCodeVersionPolicy) -> Result<(), AgentProviderError> {
    if policy.supports_permission_assert {
        return Ok(());
    }
    Err(AgentProviderError::Other {
        code: ERR_OPENCODE_PERMISSION_ASSERT_UNSUPPORTED,
        message: format!(
            "OpenCode {} does not support permission.assert; scoped session-mcp tool creation requires v2 >= {}.{}.{}",
            policy.version.triplet(),
            MIN_OPENCODE_PERMISSION_ASSERT_VERSION.0,
            MIN_OPENCODE_PERMISSION_ASSERT_VERSION.1,
            MIN_OPENCODE_PERMISSION_ASSERT_VERSION.2
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_prerelease_precedes_matching_release() {
        let rc_min = parse_opencode_version("2.0.10-rc.1").expect("parse");
        assert!(!rc_min.is_at_least(MIN_OPENCODE_V2_VERSION));
        assert_eq!(
            evaluate_opencode_version(&rc_min).unwrap_err().code(),
            ERR_OPENCODE_VERSION_UNSUPPORTED
        );

        let release_min = parse_opencode_version("2.0.10").expect("parse");
        assert!(release_min.is_at_least(MIN_OPENCODE_V2_VERSION));
        assert!(evaluate_opencode_version(&release_min).is_ok());

        let rc_perm = parse_opencode_version("2.0.29-rc.1").expect("parse");
        assert!(!rc_perm.is_at_least(MIN_OPENCODE_PERMISSION_ASSERT_VERSION));
        let p_rc = evaluate_opencode_version(&rc_perm).expect("2.0.29-rc.1 >= 2.0.10");
        assert!(!p_rc.supports_permission_assert);

        let release_perm = parse_opencode_version("2.0.29").expect("parse");
        let p_rel = evaluate_opencode_version(&release_perm).expect("2.0.29 allowed");
        assert!(p_rel.supports_permission_assert);
    }
}
