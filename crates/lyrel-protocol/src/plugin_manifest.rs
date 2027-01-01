//! Pure Rust, `wasm32`-clean `lyrel-plugin.json` manifest model and validator.
//!
//! Enforces strict plugin identifier rules, blocks hijacking of the 21 protected
//! built-in module IDs, validates SemVer versions and compatibility ranges, prevents
//! relative path traversal for server/client entries, and guarantees `build` commands
//! use pure argv arrays (never shell strings or shell wrappers).

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical manifest filename placed at the root of a Lyrel plugin directory.
pub const PLUGIN_MANIFEST_FILENAME: &str = "lyrel-plugin.json";

/// Maximum allowed length for a plugin identifier.
pub const MAX_PLUGIN_ID_LEN: usize = 64;

/// Exact 21 built-in module identifiers protected from third-party preemption.
pub const PROTECTED_BUILTIN_PLUGIN_IDS: [&str; 21] = [
    // 7 built-in providers
    "antigravity-provider",
    "fx-provider",
    "goose-provider",
    "hermes-provider",
    "hoplite-provider",
    "mistral-vibe-provider",
    "muse-provider",
    // 11 built-in usage sources
    "claude-usage-source",
    "codex-usage-source",
    "copilot-usage-source",
    "cursor-usage-source",
    "grok-usage-source",
    "kimi-usage-source",
    "minimax-usage-source",
    "omp-usage-source",
    "opencode-go-usage-source",
    "openrouter-host-usage-source",
    "zai-usage-source",
    // 2 built-in tunnels
    "cloudflared-tunnel",
    "tailscale-funnel",
    // 1 built-in worktree hook
    "worktree-include",
];

/// Shell interpreter basenames rejected as `build[0]` wrappers.
const FORBIDDEN_SHELL_WRAPPERS: &[&str] = &[
    "sh",
    "sh.exe",
    "bash",
    "bash.exe",
    "zsh",
    "zsh.exe",
    "dash",
    "dash.exe",
    "ash",
    "ash.exe",
    "fish",
    "fish.exe",
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
];

/// Returns `true` when `id` belongs to one of the 21 protected built-in modules.
pub fn is_protected_builtin_plugin_id(id: &str) -> bool {
    PROTECTED_BUILTIN_PLUGIN_IDS.contains(&id)
}

/// Stable error codes returned by [`parse_plugin_manifest`] and [`PluginManifest::validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginManifestErrorCode {
    /// Manifest JSON could not be parsed or had invalid field types.
    InvalidJson,
    /// Plugin `id` failed the strict identifier regex or length limit.
    InvalidId,
    /// Plugin `id` attempted to preempt one of the 21 built-in modules.
    ProtectedBuiltinId,
    /// Plugin `version` is not a valid SemVer version string.
    InvalidVersion,
    /// Plugin `lyrel` compatibility range is not a valid SemVer requirement.
    InvalidLyrelRange,
    /// Plugin `server` entry is empty, absolute, contains NUL, or traverses outside root.
    InvalidServerEntry,
    /// Plugin `client.entry` or `client.htmlFrame.entry` is invalid or traverses outside root.
    InvalidClientEntry,
    /// Plugin `client.sha256` is not a 64-character hexadecimal SHA-256 digest.
    InvalidClientSha256,
    /// Plugin `client.apiVersion` is not a valid SemVer version or range.
    InvalidClientApiVersion,
    /// Plugin `build` was provided as a shell string instead of a pure argv array.
    BuildShellStringForbidden,
    /// Plugin `build[0]` invokes a shell interpreter wrapper.
    BuildShellWrapperForbidden,
    /// Plugin `build` argv array is empty or contains invalid arguments.
    InvalidBuildArgv,
    /// Optional manifest path or URL field (e.g. `icon`, `homepage`) is invalid.
    InvalidPath,
    /// Optional `homepage` field is not a strict absolute `https://` URL.
    InvalidHomepage,
}

impl PluginManifestErrorCode {
    /// Returns the stable `snake_case` wire code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidJson => "invalid_json",
            Self::InvalidId => "invalid_id",
            Self::ProtectedBuiltinId => "protected_builtin_id",
            Self::InvalidVersion => "invalid_version",
            Self::InvalidLyrelRange => "invalid_lyrel_range",
            Self::InvalidServerEntry => "invalid_server_entry",
            Self::InvalidClientEntry => "invalid_client_entry",
            Self::InvalidClientSha256 => "invalid_client_sha256",
            Self::InvalidClientApiVersion => "invalid_client_api_version",
            Self::BuildShellStringForbidden => "build_shell_string_forbidden",
            Self::BuildShellWrapperForbidden => "build_shell_wrapper_forbidden",
            Self::InvalidBuildArgv => "invalid_build_argv",
            Self::InvalidPath => "invalid_path",
            Self::InvalidHomepage => "invalid_homepage",
        }
    }
}

/// Structured manifest parse or validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifestError {
    /// Stable error code suitable for wire responses and UI mapping.
    pub code: PluginManifestErrorCode,
    /// Human-readable diagnostic message.
    pub message: String,
}

impl PluginManifestError {
    fn new(code: PluginManifestErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for PluginManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for PluginManifestError {}

/// Optional sandboxed `HtmlFrame` metadata declared inside `client`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginHtmlFrameManifest {
    /// Relative path to the sandboxed HTML entry document.
    pub entry: String,
    /// Explicit CSP allowlist of resource origins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_domains: Vec<String>,
    /// Explicit CSP allowlist of network connect origins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connect_domains: Vec<String>,
}

/// Optional client extension bundle metadata inside `lyrel-plugin.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginClientBundleManifest {
    /// Relative path to the client extension entry file or bundle archive.
    pub entry: String,
    /// Optional expected SHA-256 hex digest for cache integrity verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Optional client extension API SemVer requirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    /// Whether the bundle is signed for `nsh/extensions` loading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed: Option<bool>,
    /// Optional declarative/sandboxed `HtmlFrame` UI contribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_frame: Option<PluginHtmlFrameManifest>,
    /// Optional relative path to a zero-`eval` declarative client contributions JSON file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributions_path: Option<String>,
    /// Optional inline zero-`eval` declarative client contributions descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributions: Option<Value>,
}

/// Validated `lyrel-plugin.json` manifest contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    /// Unique lowercase kebab-case identifier (`^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$`).
    pub id: String,
    /// Optional human-readable display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Plugin semantic version (`major.minor.patch[-prerelease][+build]`).
    pub version: String,
    /// Compatible Lyrel host SemVer range (e.g. `>=0.1.0 <2.0.0`).
    pub lyrel: String,
    /// Relative path to the server subprocess executable entry.
    pub server: String,
    /// Optional client UI contribution metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<PluginClientBundleManifest>,
    /// Optional pure argv build command executed with `shell: false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<Vec<String>>,
    /// Optional short description shown in the Plugins directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional relative path to a plugin icon asset (validated before rendering).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Optional HTTPS homepage URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Optional SPDX license expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Optional declared minimum permission hints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
    /// Optional declarative settings JSON schema for unsigned/remote UIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_schema: Option<Value>,
    /// Optional declarative actions JSON schema for unsigned/remote UIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions_schema: Option<Value>,
}

/// Validates a plugin identifier against `^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$`.
pub fn validate_plugin_id(id: &str) -> Result<(), PluginManifestError> {
    if id.is_empty() || id.len() > MAX_PLUGIN_ID_LEN {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::InvalidId,
            format!("plugin id length must be between 1 and {MAX_PLUGIN_ID_LEN}"),
        ));
    }
    let bytes = id.as_bytes();
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::InvalidId,
            "plugin id must start and end with a lowercase ASCII letter or digit",
        ));
    }
    if !bytes.iter().all(|&b| is_alnum(b) || b == b'-') {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::InvalidId,
            "plugin id may contain only lowercase ASCII letters, digits, and '-'",
        ));
    }
    if is_protected_builtin_plugin_id(id) {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::ProtectedBuiltinId,
            format!("plugin id '{id}' is reserved for a built-in Lyrel module"),
        ));
    }
    Ok(())
}

/// Validates a non-empty relative path that cannot escape the plugin root directory.
pub fn validate_relative_plugin_path(
    path: &str,
    error_code: PluginManifestErrorCode,
    field: &str,
) -> Result<(), PluginManifestError> {
    if path.is_empty() || path.contains('\0') {
        return Err(PluginManifestError::new(
            error_code,
            format!("{field} must be a non-empty relative path without NUL bytes"),
        ));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(PluginManifestError::new(
            error_code,
            format!("{field} must be relative, not absolute"),
        ));
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(PluginManifestError::new(
            error_code,
            format!("{field} must not include a Windows drive prefix"),
        ));
    }
    for segment in path.split(['/', '\\']) {
        if segment == ".." {
            return Err(PluginManifestError::new(
                error_code,
                format!("{field} must not contain parent directory traversal ('..')"),
            ));
        }
    }
    Ok(())
}

/// Validates a pure argv `build` command array (never allowing shell wrappers).
pub fn validate_build_argv(argv: &[String]) -> Result<(), PluginManifestError> {
    if argv.is_empty() {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::InvalidBuildArgv,
            "build argv must contain at least one element",
        ));
    }
    for (idx, arg) in argv.iter().enumerate() {
        if arg.contains('\0') {
            return Err(PluginManifestError::new(
                PluginManifestErrorCode::InvalidBuildArgv,
                format!("build[{idx}] must not contain NUL bytes"),
            ));
        }
        if idx == 0 && arg.trim().is_empty() {
            return Err(PluginManifestError::new(
                PluginManifestErrorCode::InvalidBuildArgv,
                "build[0] executable must be non-empty",
            ));
        }
    }
    let program = argv[0].trim();
    let basename = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    if FORBIDDEN_SHELL_WRAPPERS.contains(&basename.as_str()) {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::BuildShellWrapperForbidden,
            format!("build executable '{program}' is a forbidden shell wrapper"),
        ));
    }
    Ok(())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates an optional plugin `homepage` as a strict absolute `https://` URL.
fn validate_homepage_url(raw: &str) -> Result<(), PluginManifestError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::InvalidHomepage,
            "homepage must be a strict absolute https:// URL without control characters or whitespace",
        ));
    }
    if !trimmed.to_ascii_lowercase().starts_with("https://") {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::InvalidHomepage,
            "homepage must use the https:// scheme",
        ));
    }
    let after_scheme = &trimmed["https://".len()..];
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let host_only = if host.starts_with('[') {
        host.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        host.split(':').next().unwrap_or("")
    };
    if host_only.is_empty() {
        return Err(PluginManifestError::new(
            PluginManifestErrorCode::InvalidHomepage,
            "homepage must include a valid host",
        ));
    }
    Ok(())
}

impl PluginManifest {
    /// Validates all manifest fields against Lyrel's security and compatibility rules.
    pub fn validate(&self) -> Result<(), PluginManifestError> {
        validate_plugin_id(&self.id)?;
        SemVer::parse(&self.version).map_err(|msg| {
            PluginManifestError::new(PluginManifestErrorCode::InvalidVersion, msg)
        })?;
        SemVerReq::parse(&self.lyrel).map_err(|msg| {
            PluginManifestError::new(PluginManifestErrorCode::InvalidLyrelRange, msg)
        })?;
        validate_relative_plugin_path(
            &self.server,
            PluginManifestErrorCode::InvalidServerEntry,
            "server",
        )?;
        if let Some(client) = &self.client {
            validate_relative_plugin_path(
                &client.entry,
                PluginManifestErrorCode::InvalidClientEntry,
                "client.entry",
            )?;
            if let Some(sha) = &client.sha256
                && !is_sha256_hex(sha)
            {
                return Err(PluginManifestError::new(
                    PluginManifestErrorCode::InvalidClientSha256,
                    "client.sha256 must be a 64-character hexadecimal string",
                ));
            }
            if let Some(api_version) = &client.api_version {
                SemVerReq::parse(api_version).map_err(|msg| {
                    PluginManifestError::new(PluginManifestErrorCode::InvalidClientApiVersion, msg)
                })?;
            }
            if let Some(html_frame) = &client.html_frame {
                validate_relative_plugin_path(
                    &html_frame.entry,
                    PluginManifestErrorCode::InvalidClientEntry,
                    "client.htmlFrame.entry",
                )?;
            }
            if let Some(contributions_path) = &client.contributions_path {
                validate_relative_plugin_path(
                    contributions_path,
                    PluginManifestErrorCode::InvalidClientEntry,
                    "client.contributionsPath",
                )?;
            }
        }
        if let Some(build) = &self.build {
            validate_build_argv(build)?;
        }
        if let Some(icon) = &self.icon {
            validate_relative_plugin_path(icon, PluginManifestErrorCode::InvalidPath, "icon")?;
        }
        if let Some(homepage) = &self.homepage {
            validate_homepage_url(homepage)?;
        }
        Ok(())
    }

    /// Returns `true` if `host_version` satisfies this manifest's `lyrel` range.
    pub fn is_compatible_with(&self, host_version: &SemVer) -> bool {
        SemVerReq::parse(&self.lyrel)
            .map(|req| req.matches(host_version))
            .unwrap_or(false)
    }
}

/// Parses and validates a `lyrel-plugin.json` document from raw JSON text.
///
/// Rejects shell-string `build` values explicitly with
/// [`PluginManifestErrorCode::BuildShellStringForbidden`].
pub fn parse_plugin_manifest(raw_json: &str) -> Result<PluginManifest, PluginManifestError> {
    let value: Value = serde_json::from_str(raw_json).map_err(|err| {
        PluginManifestError::new(PluginManifestErrorCode::InvalidJson, err.to_string())
    })?;
    let obj = value.as_object().ok_or_else(|| {
        PluginManifestError::new(
            PluginManifestErrorCode::InvalidJson,
            "manifest root must be a JSON object",
        )
    })?;
    if let Some(build_val) = obj.get("build") {
        match build_val {
            Value::String(_) => {
                return Err(PluginManifestError::new(
                    PluginManifestErrorCode::BuildShellStringForbidden,
                    "build must be a pure argv array of strings, not a shell string",
                ));
            }
            Value::Null | Value::Array(_) => {}
            _ => {
                return Err(PluginManifestError::new(
                    PluginManifestErrorCode::InvalidBuildArgv,
                    "build must be an array of argument strings",
                ));
            }
        }
    }
    let manifest: PluginManifest = serde_json::from_value(value).map_err(|err| {
        PluginManifestError::new(PluginManifestErrorCode::InvalidJson, err.to_string())
    })?;
    manifest.validate()?;
    Ok(manifest)
}

/// Lightweight SemVer 2.0.0 version representation (`wasm32`-clean, zero external deps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    /// Major version component.
    pub major: u64,
    /// Minor version component.
    pub minor: u64,
    /// Patch version component.
    pub patch: u64,
    /// Optional dot-separated prerelease identifiers.
    pub prerelease: Vec<String>,
    /// Optional dot-separated build metadata identifiers.
    pub build: Vec<String>,
}

impl SemVer {
    /// Parses a strict SemVer `major.minor.patch[-prerelease][+build]` string.
    pub fn parse(input: &str) -> Result<Self, String> {
        let s = input.trim();
        if s.is_empty() {
            return Err("version string must not be empty".to_owned());
        }
        let (without_build, build) = match s.split_once('+') {
            Some((left, right)) => {
                let ids = parse_ident_list(right, "build metadata")?;
                (left, ids)
            }
            None => (s, Vec::new()),
        };
        let (core, prerelease) = match without_build.split_once('-') {
            Some((left, right)) => {
                let ids = parse_prerelease_list(right)?;
                (left, ids)
            }
            None => (without_build, Vec::new()),
        };
        let mut parts = core.split('.');
        let major = parse_numeric_part(parts.next(), "major")?;
        let minor = parse_numeric_part(parts.next(), "minor")?;
        let patch = parse_numeric_part(parts.next(), "patch")?;
        if parts.next().is_some() {
            return Err(format!("invalid semver '{input}': too many components"));
        }
        Ok(Self {
            major,
            minor,
            patch,
            prerelease,
            build,
        })
    }

    fn cmp_precedence(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| cmp_prerelease(&self.prerelease, &other.prerelease))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_precedence(other)
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            write!(f, "-{}", self.prerelease.join("."))?;
        }
        if !self.build.is_empty() {
            write!(f, "+{}", self.build.join("."))?;
        }
        Ok(())
    }
}

fn parse_numeric_part(part: Option<&str>, name: &str) -> Result<u64, String> {
    let text = part.ok_or_else(|| format!("missing semver {name} component"))?;
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid semver {name} component '{text}'"));
    }
    if text.len() > 1 && text.starts_with('0') {
        return Err(format!(
            "invalid semver {name} component '{text}': leading zero"
        ));
    }
    text.parse::<u64>()
        .map_err(|_| format!("semver {name} component overflow: '{text}'"))
}

fn parse_ident_list(raw: &str, label: &str) -> Result<Vec<String>, String> {
    if raw.is_empty() {
        return Err(format!("empty semver {label}"));
    }
    let mut out = Vec::new();
    for id in raw.split('.') {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(format!("invalid semver {label} identifier '{id}'"));
        }
        out.push(id.to_owned());
    }
    Ok(out)
}

fn parse_prerelease_list(raw: &str) -> Result<Vec<String>, String> {
    let ids = parse_ident_list(raw, "prerelease")?;
    for id in &ids {
        let all_digits = id.bytes().all(|b| b.is_ascii_digit());
        if all_digits && id.len() > 1 && id.starts_with('0') {
            return Err(format!(
                "invalid semver prerelease numeric identifier '{id}': leading zero"
            ));
        }
    }
    Ok(ids)
}

fn cmp_prerelease(a: &[String], b: &[String]) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            for (x, y) in a.iter().zip(b.iter()) {
                let x_num = x
                    .bytes()
                    .all(|c| c.is_ascii_digit())
                    .then(|| x.parse::<u64>().ok())
                    .flatten();
                let y_num = y
                    .bytes()
                    .all(|c| c.is_ascii_digit())
                    .then(|| y.parse::<u64>().ok())
                    .flatten();
                let ord = match (x_num, y_num) {
                    (Some(xn), Some(yn)) => xn.cmp(&yn),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            a.len().cmp(&b.len())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Comparator {
    Any,
    Major(u64),
    MajorMinor(u64, u64),
    Eq(SemVer),
    Gt(SemVer),
    Gte(SemVer),
    Lt(SemVer),
    Lte(SemVer),
    Caret(SemVer),
    Tilde(SemVer),
}

impl Comparator {
    fn parse(token: &str) -> Result<Self, String> {
        let t = token.trim();
        if t.is_empty() {
            return Err("empty version comparator".to_owned());
        }
        if t == "*" || t.eq_ignore_ascii_case("x") {
            return Ok(Self::Any);
        }
        if let Some(rest) = t.strip_prefix(">=") {
            return Ok(Self::Gte(SemVer::parse(rest)?));
        }
        if let Some(rest) = t.strip_prefix("<=") {
            return Ok(Self::Lte(SemVer::parse(rest)?));
        }
        if let Some(rest) = t.strip_prefix('>') {
            return Ok(Self::Gt(SemVer::parse(rest)?));
        }
        if let Some(rest) = t.strip_prefix('<') {
            return Ok(Self::Lt(SemVer::parse(rest)?));
        }
        if let Some(rest) = t.strip_prefix('^') {
            return Ok(Self::Caret(SemVer::parse(rest)?));
        }
        if let Some(rest) = t.strip_prefix('~') {
            return Ok(Self::Tilde(SemVer::parse(rest)?));
        }
        if let Some(rest) = t.strip_prefix('=') {
            return Ok(Self::Eq(SemVer::parse(rest)?));
        }
        if t.contains('*') || t.contains('x') || t.contains('X') {
            let parts: Vec<&str> = t.split('.').collect();
            if parts.len() == 2 && is_wildcard(parts[1]) {
                let major = parse_numeric_part(Some(parts[0]), "major")?;
                return Ok(Self::Major(major));
            }
            if parts.len() == 3 && is_wildcard(parts[2]) {
                let major = parse_numeric_part(Some(parts[0]), "major")?;
                if is_wildcard(parts[1]) {
                    return Ok(Self::Major(major));
                }
                let minor = parse_numeric_part(Some(parts[1]), "minor")?;
                return Ok(Self::MajorMinor(major, minor));
            }
            return Err(format!("invalid wildcard version requirement '{t}'"));
        }
        Ok(Self::Eq(SemVer::parse(t)?))
    }

    fn matches(&self, v: &SemVer) -> bool {
        match self {
            Self::Any => true,
            Self::Major(maj) => v.major == *maj && v.prerelease.is_empty(),
            Self::MajorMinor(maj, min) => {
                v.major == *maj && v.minor == *min && v.prerelease.is_empty()
            }
            Self::Eq(target) => v.cmp_precedence(target) == Ordering::Equal,
            Self::Gt(target) => v.cmp_precedence(target) == Ordering::Greater,
            Self::Gte(target) => v.cmp_precedence(target) != Ordering::Less,
            Self::Lt(target) => v.cmp_precedence(target) == Ordering::Less,
            Self::Lte(target) => v.cmp_precedence(target) != Ordering::Greater,
            Self::Caret(base) => {
                if v.cmp_precedence(base) == Ordering::Less {
                    return false;
                }
                let upper = if base.major > 0 {
                    (base.major + 1, 0, 0)
                } else if base.minor > 0 {
                    (0, base.minor + 1, 0)
                } else {
                    (0, 0, base.patch + 1)
                };
                (v.major, v.minor, v.patch) < upper
            }
            Self::Tilde(base) => {
                v.cmp_precedence(base) != Ordering::Less
                    && v.major == base.major
                    && v.minor == base.minor
            }
        }
    }
}

fn is_wildcard(part: &str) -> bool {
    part == "*" || part.eq_ignore_ascii_case("x")
}

/// Lightweight SemVer compatibility range supporting `||`, AND conjunctions,
/// `^`, `~`, `=`, `>=`, `>`, `<=`, `<`, and `*` wildcards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVerReq {
    or_groups: Vec<Vec<Comparator>>,
}

impl SemVerReq {
    /// Parses a SemVer requirement string.
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("semver requirement must not be empty".to_owned());
        }
        let mut or_groups = Vec::new();
        for group_raw in trimmed.split("||") {
            let group_trimmed = group_raw.trim();
            if group_trimmed.is_empty() {
                return Err(format!(
                    "invalid semver requirement '{input}': empty branch"
                ));
            }
            let mut comps = Vec::new();
            for token in group_trimmed.split(|c: char| c.is_whitespace() || c == ',') {
                if !token.is_empty() {
                    comps.push(Comparator::parse(token)?);
                }
            }
            if comps.is_empty() {
                return Err(format!("invalid semver requirement '{input}'"));
            }
            or_groups.push(comps);
        }
        Ok(Self { or_groups })
    }

    /// Returns `true` if `version` satisfies at least one OR branch of this requirement.
    pub fn matches(&self, version: &SemVer) -> bool {
        self.or_groups
            .iter()
            .any(|group| group.iter().all(|c| c.matches(version)))
    }
}
