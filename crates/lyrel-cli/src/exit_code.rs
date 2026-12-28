//! Stable CLI exit codes and error-to-exit-code mapping.

/// Command succeeded.
pub const EXIT_OK: i32 = 0;

/// Generic or remote runtime error.
pub const EXIT_ERROR: i32 = 1;

/// Argument validation error or conflicting target (`TARGET_AMBIGUOUS`).
pub const EXIT_USAGE: i32 = 2;

/// Permission or authentication denied.
pub const EXIT_AUTH_DENIED: i32 = 3;

/// Target resource not found.
pub const EXIT_NOT_FOUND: i32 = 4;

/// Interrupted by SIGINT (Ctrl+C).
pub const EXIT_SIGINT: i32 = 130;

/// Structured CLI error carrying a stable machine-readable code and contract exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// Stable uppercase or snake-case error code.
    pub code: String,
    /// Contract exit code (`1`, `2`, `3`, `4`, or `130`).
    pub exit_code: i32,
    /// Human-readable error message.
    pub message: String,
}

impl CliError {
    /// Creates a generic/remote runtime error (exit code `1`).
    pub fn runtime(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            exit_code: EXIT_ERROR,
            message: message.into(),
        }
    }

    /// Creates an argument/usage error (exit code `2`).
    pub fn usage(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            exit_code: EXIT_USAGE,
            message: message.into(),
        }
    }

    /// Creates the canonical `TARGET_AMBIGUOUS` error (exit code `2`).
    pub fn ambiguous_target(message: impl Into<String>) -> Self {
        Self::usage("TARGET_AMBIGUOUS", message)
    }

    /// Creates a permission/authentication error (exit code `3`).
    pub fn auth_denied(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            exit_code: EXIT_AUTH_DENIED,
            message: message.into(),
        }
    }

    /// Creates a not-found error (exit code `4`).
    pub fn not_found(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            exit_code: EXIT_NOT_FOUND,
            message: message.into(),
        }
    }

    /// Creates an interrupted error (exit code `130`).
    pub fn interrupted() -> Self {
        Self {
            code: "INTERRUPTED".to_owned(),
            exit_code: EXIT_SIGINT,
            message: "Interrupted".to_owned(),
        }
    }

    /// Builds a [`CliError`] from a daemon/RPC error code using the stable exit code mapping.
    pub fn from_daemon_code(code: impl Into<String>, message: impl Into<String>) -> Self {
        let code = code.into();
        let exit_code = map_error_code_to_exit_code(&code);
        Self {
            code,
            exit_code,
            message: message.into(),
        }
    }
}

/// Maps stable machine-readable error codes to the CLI exit code contract.
pub fn map_error_code_to_exit_code(code: &str) -> i32 {
    let norm = code.trim().to_ascii_lowercase();
    match norm.as_str() {
        "target_ambiguous"
        | "invalid_args"
        | "invalid_config"
        | "invalid_host_target"
        | "invalid_listen_addr"
        | "invalid_ttl"
        | "password_required"
        | "missing_agent_id"
        | "invalid_schedule"
        | "invalid_schedule_id"
        | "invalid_cron"
        | "invalid_timezone"
        | "invalid_policy"
        | "invalid_permissions"
        | "invalid_invitation"
        | "invalid_connection"
        | "invalid_plugin_id"
        | "protected_builtin_id"
        | "invalid_json"
        | "invalid_id"
        | "invalid_manifest"
        | "invalid_version"
        | "invalid_lyrel_range"
        | "invalid_server_entry"
        | "invalid_client_entry"
        | "invalid_build_argv"
        | "build_shell_string_forbidden"
        | "build_shell_wrapper_forbidden"
        | "invalid_request"
        | "invalid_message"
        | "invalid_wav_target"
        | "unsupported_audio_format" => EXIT_USAGE,
        "permission_denied"
        | "unauthorized"
        | "forbidden"
        | "auth_denied"
        | "auth_failed"
        | "auth_required"
        | "password_required_remote"
        | "incorrect_password"
        | "credential_revoked"
        | "account_revoked"
        | "invalid_credential"
        | "invalid_invite"
        | "invite_expired"
        | "invite_used"
        | "local_client_required"
        | "heartbeat_ownership_denied"
        | "reserved_identity"
        | "path_forbidden"
        | "origin_not_allowed" => EXIT_AUTH_DENIED,
        "not_found"
        | "daemon_not_running"
        | "config_key_not_found"
        | "file_not_found"
        | "schedule_not_found"
        | "host_unknown"
        | "plugin_not_found"
        | "attempt_not_found"
        | "source_not_found"
        | "account_not_found"
        | "invitation_not_found"
        | "credential_not_found"
        | "agent_not_found"
        | "workspace_not_found"
        | "project_not_found"
        | "terminal_not_found"
        | "terminal_profile_not_found"
        | "script_not_found"
        | "provider_not_found"
        | "provider_instance_not_found" => EXIT_NOT_FOUND,
        "interrupted" => EXIT_SIGINT,
        _ => EXIT_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_stable_error_codes_to_contract_exit_codes() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(map_error_code_to_exit_code("unknown_error"), 1);
        assert_eq!(map_error_code_to_exit_code("TARGET_AMBIGUOUS"), 2);
        assert_eq!(map_error_code_to_exit_code("invalid_config"), 2);
        assert_eq!(map_error_code_to_exit_code("permission_denied"), 3);
        assert_eq!(map_error_code_to_exit_code("UNAUTHORIZED"), 3);
        assert_eq!(map_error_code_to_exit_code("DAEMON_NOT_RUNNING"), 4);
        assert_eq!(map_error_code_to_exit_code("CONFIG_KEY_NOT_FOUND"), 4);
        assert_eq!(map_error_code_to_exit_code("INTERRUPTED"), 130);
    }
}
