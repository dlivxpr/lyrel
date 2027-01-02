//! `ProviderSnapshotManager`: `cacheKey` scoping, `contentHash` (SHA-256 strictly excluding
//! `fetchedAt`), `knownHashes` hash-ref transfer, ETag matching, `stat`-only `binaryFingerprint`
//! invalidation, per-provider concurrency cap (`4`), `120s` total refresh timeout, atomic
//! `on_published` epoch commit, and tiered refresh (Direct `30min` staggered / ACP `on_demand`
//! with cross-restart disk cache).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agents::{
    AgentModeDefinition, AgentProviderError, BinaryFingerprint, CatalogRefreshPolicy,
    ProviderCatalog, ProviderClient, normalize_provider_id,
};
use crate::atomic_fs::{read_file_with_retry, write_json_atomic};
use crate::daemon_config::ProviderPreferences;

/// Built-in Paseo provider metadata and mode visual defaults.
#[derive(Debug, Clone)]
pub struct BuiltinProviderManifest {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub docs_url: Option<&'static str>,
    pub default_mode_id: Option<&'static str>,
    pub enabled_by_default: bool,
    pub modes: Vec<AgentModeDefinition>,
}

fn m(
    id: &str,
    label: &str,
    description: &str,
    icon: &str,
    color_tier: &str,
    permission_tier: &str,
    is_unattended: Option<bool>,
) -> AgentModeDefinition {
    AgentModeDefinition {
        id: id.to_owned(),
        label: label.to_owned(),
        description: Some(description.to_owned()),
        icon: Some(icon.to_owned()),
        color_tier: Some(color_tier.to_owned()),
        permission_tier: Some(permission_tier.to_owned()),
        is_unattended,
    }
}

/// Returns Paseo-aligned metadata and mode visuals for any built-in provider ID (accepting aliases).
pub fn builtin_provider_manifest(id: &str) -> Option<BuiltinProviderManifest> {
    let canonical = normalize_provider_id(id);
    let entry = match canonical {
        "claude" => BuiltinProviderManifest {
            id: "claude",
            label: "Claude",
            description: "Anthropic's multi-tool assistant with MCP support, streaming, and deep reasoning",
            docs_url: Some("https://paseo.sh/docs/supported-providers/claude-code"),
            default_mode_id: Some("auto"),
            enabled_by_default: true,
            modes: vec![
                m(
                    "plan",
                    "Plan Mode",
                    "Analyze the codebase without executing tools or edits",
                    "ShieldEllipsis",
                    "planning",
                    "planning",
                    None,
                ),
                m(
                    "default",
                    "Always Ask",
                    "Prompts for permission the first time a tool is used",
                    "Shield",
                    "safe",
                    "safe",
                    None,
                ),
                m(
                    "acceptEdits",
                    "Accept File Edits",
                    "Automatically approves edit-focused tools without prompting",
                    "ShieldPlus",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "auto",
                    "Auto mode",
                    "Uses a model classifier to review permission prompts automatically",
                    "ShieldCheck",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "bypassPermissions",
                    "Bypass",
                    "Skip all permission prompts (use with caution)",
                    "ShieldOff",
                    "dangerous",
                    "dangerous",
                    Some(true),
                ),
            ],
        },
        "codex" => BuiltinProviderManifest {
            id: "codex",
            label: "Codex",
            description: "OpenAI's Codex workspace agent with sandbox controls and optional network access",
            docs_url: Some("https://paseo.sh/docs/supported-providers/codex"),
            default_mode_id: Some("auto-review"),
            enabled_by_default: true,
            modes: vec![
                m(
                    "auto",
                    "Default Permissions",
                    "Edit files and run commands with Codex's default approval flow.",
                    "Shield",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "auto-review",
                    "Auto-review",
                    "Same workspace-write permissions as Default, but eligible `on-request` approvals are routed through the auto-reviewer subagent.",
                    "ShieldCheck",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "full-access",
                    "Full Access",
                    "Edit files, run commands, and access the network without additional prompts.",
                    "ShieldOff",
                    "dangerous",
                    "dangerous",
                    Some(true),
                ),
                m(
                    "read-only",
                    "Read only",
                    "Inspect files without editing or running writes.",
                    "ShieldEllipsis",
                    "planning",
                    "planning",
                    None,
                ),
                m(
                    "workspace-write",
                    "Workspace write",
                    "Edit files inside the workspace with approval rules.",
                    "Shield",
                    "moderate",
                    "moderate",
                    None,
                ),
            ],
        },
        "copilot" => BuiltinProviderManifest {
            id: "copilot",
            label: "Copilot",
            description: "GitHub Copilot via Agent Client Protocol with dynamic modes and session support",
            docs_url: Some("https://paseo.sh/docs/supported-providers/github-copilot"),
            default_mode_id: Some("https://agentclientprotocol.com/protocol/session-modes#agent"),
            enabled_by_default: true,
            modes: vec![
                m(
                    "https://agentclientprotocol.com/protocol/session-modes#agent",
                    "Agent",
                    "Default agent mode for conversational interactions",
                    "Shield",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "https://agentclientprotocol.com/protocol/session-modes#plan",
                    "Plan",
                    "Plan mode for creating and executing multi-step plans",
                    "ShieldEllipsis",
                    "planning",
                    "planning",
                    None,
                ),
                m(
                    "allow-all",
                    "Allow All",
                    "Automatically approves all Copilot tool, path, and URL requests.",
                    "ShieldOff",
                    "dangerous",
                    "dangerous",
                    Some(true),
                ),
            ],
        },
        "opencode" => BuiltinProviderManifest {
            id: "opencode",
            label: "OpenCode",
            description: "Open-source coding assistant with multi-provider model support",
            docs_url: Some("https://paseo.sh/docs/supported-providers/opencode"),
            default_mode_id: None,
            enabled_by_default: true,
            modes: vec![
                m(
                    "build",
                    "Build",
                    "Allows edits and tool execution for implementation work",
                    "Shield",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "plan",
                    "Plan",
                    "Read-only planning mode that avoids file edits",
                    "ShieldEllipsis",
                    "planning",
                    "planning",
                    None,
                ),
            ],
        },
        "pi" => BuiltinProviderManifest {
            id: "pi",
            label: "Pi",
            description: "Minimal terminal-based coding agent with multi-provider LLM support",
            docs_url: Some("https://paseo.sh/docs/supported-providers/pi"),
            default_mode_id: None,
            enabled_by_default: true,
            modes: vec![m(
                "default",
                "Default",
                "Standard Pi RPC execution mode.",
                "Shield",
                "moderate",
                "moderate",
                None,
            )],
        },
        "omp" => BuiltinProviderManifest {
            id: "omp",
            label: "Oh My Pi",
            description: "Multi-provider coding agent with native approvals, host tools, and subagents",
            docs_url: Some("https://paseo.sh/docs/supported-providers/omp"),
            default_mode_id: Some("full"),
            enabled_by_default: false,
            modes: vec![
                m(
                    "full",
                    "Full Access",
                    "Launches OMP with yolo approval mode so tools run without prompts.",
                    "ShieldOff",
                    "dangerous",
                    "dangerous",
                    Some(true),
                ),
                m(
                    "write",
                    "Write Approval",
                    "Launches OMP with write approval mode — reads are free, writes require approval.",
                    "ShieldAlert",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "ask",
                    "Always Ask",
                    "Launches OMP with always-ask approval mode for write and exec tools.",
                    "ShieldCheck",
                    "safe",
                    "safe",
                    None,
                ),
            ],
        },
        "antigravity" => BuiltinProviderManifest {
            id: "antigravity",
            label: "Antigravity",
            description: "Antigravity CLI on your host",
            docs_url: Some("https://paseo.sh/docs/supported-providers/antigravity#troubleshooting"),
            default_mode_id: Some("full-access"),
            enabled_by_default: true,
            modes: vec![
                m(
                    "default",
                    "Default",
                    "Prompts before edits and commands.",
                    "Shield",
                    "safe",
                    "safe",
                    None,
                ),
                m(
                    "plan",
                    "Plan",
                    "Planning instructions with approval prompts before edits.",
                    "ShieldEllipsis",
                    "safe",
                    "safe",
                    None,
                ),
                m(
                    "accept-edits",
                    "Accept Edits",
                    "Auto-approves file edits.",
                    "ShieldPlus",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "auto",
                    "Auto",
                    "Attended mode that may write outside the workspace.",
                    "ShieldAlert",
                    "dangerous",
                    "dangerous",
                    Some(false),
                ),
                m(
                    "full-access",
                    "Full access",
                    "Approve tool requests without asking.",
                    "ShieldOff",
                    "dangerous",
                    "dangerous",
                    Some(true),
                ),
            ],
        },
        "kimi" => BuiltinProviderManifest {
            id: "kimi",
            label: "Kimi",
            description: "Moonshot AI's Kimi CLI via Agent Client Protocol",
            docs_url: None,
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "cursor" => BuiltinProviderManifest {
            id: "cursor",
            label: "Cursor",
            description: "Cursor Agent CLI via Agent Client Protocol",
            docs_url: None,
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "kiro" => BuiltinProviderManifest {
            id: "kiro",
            label: "Kiro",
            description: "AWS Kiro CLI via Agent Client Protocol",
            docs_url: None,
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "trae" => BuiltinProviderManifest {
            id: "trae",
            label: "Trae",
            description: "Trae CLI via Agent Client Protocol",
            docs_url: None,
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "mistral-vibe" => BuiltinProviderManifest {
            id: "mistral-vibe",
            label: "Mistral Vibe",
            description: "Mistral's open-source coding assistant",
            docs_url: None,
            default_mode_id: None,
            enabled_by_default: true,
            modes: vec![
                m(
                    "ask",
                    "Ask",
                    "Prompts before tool execution.",
                    "Shield",
                    "safe",
                    "safe",
                    None,
                ),
                m(
                    "accept-edits",
                    "Accept Edits",
                    "Auto-approves file edits.",
                    "ShieldPlus",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "smart-approve",
                    "Smart Approve",
                    "Uses smart approval classification.",
                    "ShieldCheck",
                    "moderate",
                    "moderate",
                    None,
                ),
                m(
                    "auto-approve",
                    "Auto Approve",
                    "Approves all tool calls automatically.",
                    "ShieldOff",
                    "dangerous",
                    "dangerous",
                    Some(true),
                ),
            ],
        },
        "fx" => BuiltinProviderManifest {
            id: "fx",
            label: "fx",
            description: "Vercel Labs' native coding agent through `fx acp`",
            docs_url: Some("https://paseo.sh/docs/supported-providers/fx"),
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "goose" => BuiltinProviderManifest {
            id: "goose",
            label: "goose",
            description: "A local, extensible, open source AI agent that automates engineering tasks",
            docs_url: None,
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "hermes" => BuiltinProviderManifest {
            id: "hermes",
            label: "Hermes",
            description: "Nous Research self-improving AI agent",
            docs_url: None,
            default_mode_id: None,
            enabled_by_default: true,
            modes: vec![m(
                "full-access",
                "Full access",
                "Approve tool requests without asking.",
                "ShieldOff",
                "dangerous",
                "dangerous",
                Some(true),
            )],
        },
        "hoplite" => BuiltinProviderManifest {
            id: "hoplite",
            label: "Hoplite",
            description: "Hoplite's coding agent through the local `hoplite acp` bridge",
            docs_url: Some("https://paseo.sh/docs/supported-providers/hoplite"),
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "muse-code" => BuiltinProviderManifest {
            id: "muse-code",
            label: "Muse Code",
            description: "Muse Code CLI via Muse Server Protocol",
            docs_url: Some("https://paseo.sh/docs/supported-providers/muse-code"),
            default_mode_id: None,
            enabled_by_default: true,
            modes: Vec::new(),
        },
        "mock" => BuiltinProviderManifest {
            id: "mock",
            label: "Mock Load Test",
            description: "Development-only provider that emits synthetic agent traffic for performance tests",
            docs_url: None,
            default_mode_id: Some("load-test"),
            enabled_by_default: true,
            modes: vec![
                m(
                    "load-test",
                    "Load Test",
                    "Streams repeated markdown, reasoning, and tool calls for app stress testing",
                    "ShieldOff",
                    "dangerous",
                    "dangerous",
                    None,
                ),
                m(
                    "approval-test",
                    "Approval Test",
                    "Alternate development-only permission mode for preference tests",
                    "ShieldCheck",
                    "safe",
                    "safe",
                    None,
                ),
            ],
        },
        "mock-slow" => BuiltinProviderManifest {
            id: "mock-slow",
            label: "Mock Slow Provider",
            description: "Dev-only: hangs during model discovery to test loading and timeout UI",
            docs_url: None,
            default_mode_id: Some("default"),
            enabled_by_default: true,
            modes: vec![m(
                "default",
                "Default",
                "Dev-only mode for the mock slow provider",
                "ShieldOff",
                "dangerous",
                "dangerous",
                None,
            )],
        },
        _ => return None,
    };
    Some(entry)
}

const CANONICAL_DISPLAY_ORDER: &[&str] = &[
    "claude",
    "codex",
    "copilot",
    "opencode",
    "pi",
    "omp",
    "kimi",
    "cursor",
    "goose",
    "kiro",
    "antigravity",
    "mistral-vibe",
    "muse-code",
    "trae",
    "fx",
    "hermes",
    "hoplite",
];

/// Decorates `catalog.modes` with Paseo `provider-manifest.ts` visual metadata (`icon`,
/// `colorTier`, `permissionTier`, `isUnattended`) without overwriting explicit provider values.
pub fn decorate_catalog_modes(provider: &dyn ProviderClient, catalog: &mut ProviderCatalog) {
    let manifest = builtin_provider_manifest(provider.provider_id()).or_else(|| {
        provider
            .parent_provider_id()
            .and_then(builtin_provider_manifest)
    });
    for mode in &mut catalog.modes {
        let client_vis = provider.mode_visuals(&mode.id);
        let manifest_vis = manifest
            .as_ref()
            .and_then(|mf| mf.modes.iter().find(|d| d.id == mode.id));
        if mode.icon.is_none() {
            mode.icon = client_vis
                .as_ref()
                .and_then(|v| v.icon.clone())
                .or_else(|| manifest_vis.and_then(|v| v.icon.clone()));
        }
        if mode.color_tier.is_none() {
            mode.color_tier = client_vis
                .as_ref()
                .and_then(|v| v.color_tier.clone())
                .or_else(|| manifest_vis.and_then(|v| v.color_tier.clone()));
        }
        if mode.permission_tier.is_none() {
            mode.permission_tier = client_vis
                .as_ref()
                .and_then(|v| v.permission_tier.clone())
                .or_else(|| manifest_vis.and_then(|v| v.permission_tier.clone()));
        }
        if mode.is_unattended.is_none() {
            mode.is_unattended = client_vis
                .as_ref()
                .and_then(|v| v.is_unattended)
                .or_else(|| manifest_vis.and_then(|v| v.is_unattended));
        }
        if mode.description.is_none() {
            mode.description = client_vis
                .as_ref()
                .and_then(|v| v.description.clone())
                .or_else(|| manifest_vis.and_then(|v| v.description.clone()));
        }
    }
}

fn default_true() -> bool {
    true
}

/// Default timeout when refreshing a single provider catalog snapshot (`75s`, kept under the
/// `120s` total refresh cap so Claude `model-discovery`'s `60s` clean-exit wait is not cancelled).
pub const DEFAULT_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(75);

/// Default total timeout across a full multi-provider snapshot refresh (`120s`).
pub const DEFAULT_TOTAL_REFRESH_TIMEOUT: Duration = Duration::from_secs(120);

/// Hard limit on concurrent catalog probes for a single provider (`4`).
pub const MAX_CONCURRENT_PROBES_PER_PROVIDER: usize = 4;

/// Default staggered background refresh interval for Direct (`Background`) providers (`30min`).
pub const DIRECT_BACKGROUND_REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// Default stagger offset applied between Direct providers in the single background timer.
pub const DEFAULT_STAGGER_STEP: Duration = Duration::from_secs(2);

/// Callback invoked atomically when a snapshot entry wins commit and is published.
pub type OnPublishedCallback = Arc<dyn Fn(&ProviderSnapshotEntry) + Send + Sync>;

/// One cached provider snapshot entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSnapshotEntry {
    pub provider: String,
    pub cache_key: String,
    /// SHA-256 hex digest computed strictly over the catalog payload (excluding `fetchedAt`).
    pub content_hash: String,
    pub fetched_at: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<ProviderCatalog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// True when the response omits `catalog` because the client already holds `content_hash`.
    #[serde(default)]
    pub ref_only: bool,
    /// Metadata-only (`stat`) binary fingerprint observed when this entry was fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_fingerprint: Option<BinaryFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_mode_id: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub requires_opt_in: bool,
    #[serde(default)]
    pub requires_configuration: bool,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub has_installation_hooks: bool,
    /// `"ready" | "loading" | "error" | "unavailable"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_refresh: Option<CatalogRefreshPolicy>,
}

/// Combined snapshot payload returned by `get_providers_snapshot_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersSnapshotResponse {
    pub cache_key: String,
    pub etag: String,
    pub not_modified: bool,
    pub entries: Vec<ProviderSnapshotEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotDiskCacheFile {
    entries: Vec<ProviderSnapshotEntry>,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<(String, String), ProviderSnapshotEntry>,
    next_epoch: HashMap<(String, String), u64>,
    committed_epoch: HashMap<(String, String), u64>,
}

/// Computes the deterministic `cacheKey` for an optional working directory context.
pub fn snapshot_cache_key(cwd: Option<&str>) -> String {
    match cwd.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => format!("cwd:{dir}"),
        None => "global".to_owned(),
    }
}

/// Computes the deterministic `cacheKey` scoped by a provider's optional custom cache key.
pub fn snapshot_cache_key_for_provider(provider: &dyn ProviderClient, cwd: Option<&str>) -> String {
    let base = snapshot_cache_key(cwd);
    match provider
        .custom_cache_key()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => format!("{base}|key:{custom}"),
        None => base,
    }
}

/// Computes the SHA-256 `contentHash` over a catalog payload strictly **excluding** `fetchedAt`.
pub fn compute_catalog_content_hash(catalog: &ProviderCatalog) -> String {
    // Canonical serialization of catalog fields (fetchedAt is never part of ProviderCatalog).
    let canonical = serde_json::to_vec(catalog).unwrap_or_default();
    let digest = Sha256::digest(&canonical);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn compute_combined_etag(entries: &[ProviderSnapshotEntry]) -> String {
    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update(entry.provider.as_bytes());
        hasher.update(b":");
        hasher.update(entry.content_hash.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Manages cached provider catalogs with `stat`-only fingerprint invalidation, per-provider
/// concurrency limits, atomic epoch publication, hash-reference transfer, and tiered refresh.
pub struct ProviderSnapshotManager {
    providers: RwLock<BTreeMap<String, Arc<dyn ProviderClient>>>,
    preferences: RwLock<ProviderPreferences>,
    semaphores: Mutex<HashMap<String, Arc<Semaphore>>>,
    cache: Mutex<CacheState>,
    refresh_timeout: Duration,
    total_refresh_timeout: Duration,
    background_interval: Duration,
    stagger_step: Duration,
    disk_cache_path: Option<PathBuf>,
    on_published: RwLock<Option<OnPublishedCallback>>,
}

impl ProviderSnapshotManager {
    pub fn new(providers: Vec<Arc<dyn ProviderClient>>) -> Self {
        let mut map = BTreeMap::new();
        for p in providers {
            map.insert(p.provider_id().to_owned(), p);
        }
        Self {
            providers: RwLock::new(map),
            preferences: RwLock::new(ProviderPreferences::default()),
            semaphores: Mutex::new(HashMap::new()),
            cache: Mutex::new(CacheState::default()),
            refresh_timeout: DEFAULT_SNAPSHOT_TIMEOUT,
            total_refresh_timeout: DEFAULT_TOTAL_REFRESH_TIMEOUT,
            background_interval: DIRECT_BACKGROUND_REFRESH_INTERVAL,
            stagger_step: DEFAULT_STAGGER_STEP,
            disk_cache_path: None,
            on_published: RwLock::new(None),
        }
    }

    /// Replaces the in-memory [`ProviderPreferences`] snapshot (persisted via [`DaemonConfigStore`]).
    pub fn set_preferences(&self, prefs: ProviderPreferences) {
        *self.preferences.write().unwrap_or_else(|e| e.into_inner()) = prefs;
    }

    /// Returns a clone of the active [`ProviderPreferences`].
    pub fn preferences(&self) -> ProviderPreferences {
        self.preferences
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns whether `provider` is effectively enabled considering persisted preferences.
    pub fn effective_enabled(&self, provider: &dyn ProviderClient) -> bool {
        let pid = provider.provider_id();
        let canonical = normalize_provider_id(pid);
        let guard = self.preferences.read().unwrap_or_else(|e| e.into_inner());
        guard
            .overrides
            .get(canonical)
            .or_else(|| guard.overrides.get(pid))
            .and_then(|o| o.enabled)
            .unwrap_or_else(|| provider.is_enabled())
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.refresh_timeout = timeout;
        self
    }

    pub fn with_background_schedule(mut self, interval: Duration, stagger_step: Duration) -> Self {
        self.background_interval = interval;
        self.stagger_step = stagger_step;
        self
    }

    /// Configures a persistent disk cache file (loaded immediately if readable) used primarily
    /// for cross-restart `OnDemand` (ACP) provider snapshots.
    pub fn with_disk_cache(mut self, path: PathBuf) -> Self {
        self.disk_cache_path = Some(path);
        self.load_disk_cache();
        self
    }

    /// Installs an atomic publication callback invoked only when a refresh wins commit.
    pub fn set_on_published(&self, callback: OnPublishedCallback) {
        *self.on_published.write().unwrap_or_else(|e| e.into_inner()) = Some(callback);
    }

    /// Returns the configured disk cache path, if any.
    pub fn disk_cache_path(&self) -> Option<&Path> {
        self.disk_cache_path.as_deref()
    }

    /// Registers or replaces a provider adapter (mutable builder convenience).
    pub fn register_provider(&mut self, provider: Arc<dyn ProviderClient>) {
        self.upsert_provider(provider);
    }

    /// Dynamically registers or replaces a provider adapter at runtime.
    pub fn upsert_provider(&self, provider: Arc<dyn ProviderClient>) {
        let id = provider.provider_id().to_owned();
        self.providers
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), provider);
        // Clear cached snapshots for this provider ID so changed configs/parents re-evaluate.
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.retain(|(pid, _), _| pid != &id);
    }

    /// Dynamically removes a provider adapter and all of its cached snapshots.
    pub fn remove_provider(&self, provider_id: &str) -> bool {
        let removed = self
            .providers
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider_id)
            .is_some();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.retain(|(pid, _), _| pid != provider_id);
        cache.next_epoch.retain(|(pid, _), _| pid != provider_id);
        cache
            .committed_epoch
            .retain(|(pid, _), _| pid != provider_id);
        drop(cache);
        self.semaphores
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider_id);
        removed
    }

    /// Looks up a registered provider adapter by ID (supporting `"traecli"` / `"muse"` aliases).
    pub fn get_provider(&self, id: &str) -> Option<Arc<dyn ProviderClient>> {
        let guard = self.providers.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(id)
            .or_else(|| guard.get(normalize_provider_id(id)))
            .cloned()
    }

    /// Returns all registered provider adapters ordered by persisted `preferences.order`,
    /// then Paseo canonical order (with derived instances following their parent and mocks last).
    pub fn all_providers(&self) -> Vec<Arc<dyn ProviderClient>> {
        let list: Vec<Arc<dyn ProviderClient>> = self
            .providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        let order = self
            .preferences
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .order
            .clone();
        sort_providers_with_order(list, &order)
    }

    /// Loads persisted snapshots from disk cache without spawning any provider processes.
    pub fn load_disk_cache(&self) -> usize {
        let Some(ref path) = self.disk_cache_path else {
            return 0;
        };
        if !path.exists() {
            return 0;
        }
        let Ok(bytes) = read_file_with_retry(path) else {
            return 0;
        };
        let Ok(parsed) = serde_json::from_slice::<SnapshotDiskCacheFile>(&bytes) else {
            return 0;
        };
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut loaded = 0usize;
        for entry in parsed.entries {
            let key = (entry.provider.clone(), entry.cache_key.clone());
            guard.entries.insert(key, entry);
            loaded += 1;
        }
        loaded
    }

    /// Persists all cached snapshot entries atomically to `disk_cache_path`.
    pub fn persist_disk_cache(&self) {
        let Some(ref path) = self.disk_cache_path else {
            return;
        };
        let entries: Vec<ProviderSnapshotEntry> = {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let mut v: Vec<_> = guard.entries.values().cloned().collect();
            v.sort_by(|a, b| (&a.provider, &a.cache_key).cmp(&(&b.provider, &b.cache_key)));
            v
        };
        let _ = write_json_atomic(path, &SnapshotDiskCacheFile { entries });
    }

    /// Checks whether a cached entry is still valid strictly via `stat`-only `binaryFingerprint`.
    /// Never spawns any process.
    fn get_valid_cached_entry(
        &self,
        provider: &Arc<dyn ProviderClient>,
        cache_key: &str,
    ) -> Option<ProviderSnapshotEntry> {
        let pid = provider.provider_id();
        let cached = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(&(pid.to_owned(), cache_key.to_owned()))
            .cloned()?;
        let current_fp = provider.binary_fingerprint();
        if current_fp != cached.binary_fingerprint {
            // Binary metadata changed on disk: invalidate without spawning anything.
            return None;
        }
        Some(cached)
    }

    /// Clears cached snapshots for a single provider ID so updated enablement or config
    /// takes effect immediately on the next query.
    pub fn invalidate_provider(&self, provider_id: &str) {
        let canonical = normalize_provider_id(provider_id);
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .entries
            .retain(|(pid, _), _| pid != provider_id && pid != canonical);
        cache
            .next_epoch
            .retain(|(pid, _), _| pid != provider_id && pid != canonical);
        cache
            .committed_epoch
            .retain(|(pid, _), _| pid != provider_id && pid != canonical);
        drop(cache);
        self.persist_disk_cache();
    }

    /// Returns a valid cached snapshot entry when present. On cache miss, refreshes the targeted
    /// provider (including `OnDemand` ACP providers requested explicitly via single-provider
    /// RPCs such as `list_provider_models_request` / `list_provider_modes_request`).
    ///
    /// Global `get_snapshot(..., filter_providers: None, force_refresh: false)` continues to skip
    /// cold uncached `OnDemand` providers so background startup never spawns every CLI.
    pub async fn get_cached_or_refresh_provider(
        &self,
        provider_id: &str,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<ProviderSnapshotEntry, AgentProviderError> {
        let provider = self
            .get_provider(provider_id)
            .ok_or_else(|| AgentProviderError::Unavailable(provider_id.to_owned()))?;
        let canonical_id = provider.provider_id().to_owned();
        let cache_key = snapshot_cache_key_for_provider(provider.as_ref(), cwd);
        if let Some(cached) = self.get_valid_cached_entry(&provider, &cache_key) {
            let installed = provider.is_binary_installed().await;
            return Ok(self.enrich_entry(provider.as_ref(), cached, installed, None));
        }
        self.refresh_provider(&canonical_id, cwd, cancel).await
    }

    /// Refreshes one provider's catalog respecting per-provider concurrency (`4`), timeout,
    /// external cancellation, and atomic epoch commit (preventing stale overwrites).
    pub async fn refresh_provider(
        &self,
        provider_id: &str,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<ProviderSnapshotEntry, AgentProviderError> {
        let provider = self
            .get_provider(provider_id)
            .ok_or_else(|| AgentProviderError::Unavailable(provider_id.to_owned()))?;
        let canonical_id = provider.provider_id().to_owned();
        let cache_key = snapshot_cache_key_for_provider(provider.as_ref(), cwd);
        let key = (canonical_id.clone(), cache_key.clone());

        let enabled = self.effective_enabled(provider.as_ref());
        let installed = provider.is_binary_installed().await;
        if !enabled {
            let fetched_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            let disabled_hash = sha256_hex(format!("disabled:{canonical_id}").as_bytes());
            let entry = self.enrich_entry(
                provider.as_ref(),
                ProviderSnapshotEntry {
                    provider: canonical_id,
                    cache_key,
                    content_hash: disabled_hash,
                    fetched_at,
                    available: false,
                    catalog: None,
                    error: None,
                    ref_only: false,
                    binary_fingerprint: provider.binary_fingerprint(),
                    label: None,
                    description: None,
                    docs_url: None,
                    default_mode_id: None,
                    enabled: false,
                    requires_opt_in: false,
                    requires_configuration: false,
                    installed,
                    has_installation_hooks: false,
                    status: Some("unavailable".to_owned()),
                    diagnostic: None,
                    extends: None,
                    catalog_refresh: None,
                },
                installed,
                None,
            );
            return Ok(entry);
        }

        // Assign monotonic epoch BEFORE invoking the provider probe so late responses lose.
        let started_epoch = {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let next = guard.next_epoch.entry(key.clone()).or_insert(0);
            *next += 1;
            *next
        };

        let sem = self.provider_semaphore(&canonical_id);
        let _permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
            p = sem.acquire_owned() => p.map_err(|_| AgentProviderError::Cancelled)?,
        };

        let child_cancel = cancel.child_token();
        let observed_fp = provider.binary_fingerprint();
        let catalog_res = tokio::select! {
            biased;
            _ = child_cancel.cancelled() => Err(AgentProviderError::Cancelled),
            _ = tokio::time::sleep(self.refresh_timeout) => {
                child_cancel.cancel();
                Err(AgentProviderError::Other {
                    code: "provider_snapshot_timeout",
                    message: format!("Provider '{canonical_id}' catalog fetch timed out"),
                })
            }
            res = provider.fetch_catalog(cwd, child_cancel.clone()) => res,
        };

        let fetched_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let entry = match catalog_res {
            Ok(mut catalog) => {
                decorate_catalog_modes(provider.as_ref(), &mut catalog);
                let content_hash = compute_catalog_content_hash(&catalog);
                let diag = if !catalog.available {
                    Some(provider.diagnostic().await)
                } else {
                    None
                };
                self.enrich_entry(
                    provider.as_ref(),
                    ProviderSnapshotEntry {
                        provider: canonical_id.clone(),
                        cache_key: cache_key.clone(),
                        content_hash,
                        fetched_at,
                        available: catalog.available,
                        catalog: Some(catalog),
                        error: None,
                        ref_only: false,
                        binary_fingerprint: observed_fp,
                        label: None,
                        description: None,
                        docs_url: None,
                        default_mode_id: None,
                        enabled: true,
                        requires_opt_in: false,
                        requires_configuration: false,
                        installed,
                        has_installation_hooks: false,
                        status: None,
                        diagnostic: diag.clone(),
                        extends: None,
                        catalog_refresh: None,
                    },
                    installed,
                    diag,
                )
            }
            Err(err) => {
                if matches!(err, AgentProviderError::Cancelled) {
                    return Err(err);
                }
                let error_hash = sha256_hex(err.to_string().as_bytes());
                let diag = Some(provider.diagnostic().await);
                self.enrich_entry(
                    provider.as_ref(),
                    ProviderSnapshotEntry {
                        provider: canonical_id.clone(),
                        cache_key: cache_key.clone(),
                        content_hash: error_hash,
                        fetched_at,
                        available: false,
                        catalog: None,
                        error: Some(err.to_string()),
                        ref_only: false,
                        binary_fingerprint: observed_fp,
                        label: None,
                        description: None,
                        docs_url: None,
                        default_mode_id: None,
                        enabled: true,
                        requires_opt_in: false,
                        requires_configuration: false,
                        installed,
                        has_installation_hooks: false,
                        status: Some("error".to_owned()),
                        diagnostic: diag.clone(),
                        extends: None,
                        catalog_refresh: None,
                    },
                    installed,
                    diag,
                )
            }
        };

        // Atomic epoch-guarded commit: never let a stale slower refresh overwrite a newer one.
        let (committed, winning_entry) = {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let committed_epoch = guard.committed_epoch.get(&key).copied().unwrap_or(0);
            if started_epoch < committed_epoch {
                let latest = guard.entries.get(&key).cloned().unwrap_or(entry);
                (false, latest)
            } else {
                guard.committed_epoch.insert(key.clone(), started_epoch);
                guard.entries.insert(key, entry.clone());
                (true, entry)
            }
        };

        if committed {
            if provider.catalog_refresh() == CatalogRefreshPolicy::OnDemand {
                self.persist_disk_cache();
            }
            let cb = self
                .on_published
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(callback) = cb {
                callback(&winning_entry);
            }
        }

        Ok(winning_entry)
    }

    /// Reads (or populates on cache miss / `stat`-only fingerprint change) the combined provider
    /// snapshot, enforcing `total_refresh_timeout` (`120s`), `if_none_match` ETag checks, and
    /// `known_hashes` hash-reference transfer.
    pub async fn get_snapshot(
        &self,
        cwd: Option<&str>,
        if_none_match: Option<&str>,
        known_hashes: &[String],
        filter_providers: Option<&[String]>,
        force_refresh: bool,
        cancel: CancellationToken,
    ) -> Result<ProvidersSnapshotResponse, AgentProviderError> {
        let cache_key = snapshot_cache_key(cwd);
        let known: HashSet<&str> = known_hashes.iter().map(String::as_str).collect();
        let target_providers: Vec<Arc<dyn ProviderClient>> = self
            .all_providers()
            .into_iter()
            .filter(|p| {
                filter_providers
                    .map(|f| {
                        f.iter().any(|wanted| {
                            wanted == p.provider_id()
                                || normalize_provider_id(wanted) == p.provider_id()
                        })
                    })
                    .unwrap_or(true)
            })
            .collect();

        let refresh_cancel = cancel.child_token();
        let full_entries = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                refresh_cancel.cancel();
                return Err(AgentProviderError::Cancelled);
            }
            _ = tokio::time::sleep(self.total_refresh_timeout) => {
                refresh_cancel.cancel();
                return Err(AgentProviderError::Other {
                    code: "provider_snapshot_total_timeout",
                    message: "Total provider snapshot refresh timed out".to_owned(),
                });
            }
            res = async {
                let futs = target_providers.into_iter().map(|provider| {
                    let refresh_cancel = refresh_cancel.clone();
                    async move {
                        let pid = provider.provider_id().to_owned();
                        let entry_cache_key =
                            snapshot_cache_key_for_provider(provider.as_ref(), cwd);
                        let enabled = self.effective_enabled(provider.as_ref());
                        if !enabled {
                            let installed = provider.is_binary_installed().await;
                            let disabled_hash = sha256_hex(format!("disabled:{pid}").as_bytes());
                            return Ok(self.enrich_entry(
                                provider.as_ref(),
                                ProviderSnapshotEntry {
                                    provider: pid,
                                    cache_key: entry_cache_key,
                                    content_hash: disabled_hash,
                                    fetched_at: Utc::now()
                                        .to_rfc3339_opts(SecondsFormat::Millis, true),
                                    available: false,
                                    catalog: None,
                                    error: None,
                                    ref_only: false,
                                    binary_fingerprint: provider.binary_fingerprint(),
                                    label: None,
                                    description: None,
                                    docs_url: None,
                                    default_mode_id: None,
                                    enabled: false,
                                    requires_opt_in: false,
                                    requires_configuration: false,
                                    installed,
                                    has_installation_hooks: false,
                                    status: Some("unavailable".to_owned()),
                                    diagnostic: None,
                                    extends: None,
                                    catalog_refresh: None,
                                },
                                installed,
                                None,
                            ));
                        }
                        let cached = if force_refresh {
                            None
                        } else {
                            self.get_valid_cached_entry(&provider, &entry_cache_key)
                        };
                        match cached {
                            Some(mut entry) => {
                                if let Some(ref mut cat) = entry.catalog {
                                    decorate_catalog_modes(provider.as_ref(), cat);
                                }
                                let installed = provider.is_binary_installed().await;
                                Ok(self.enrich_entry(provider.as_ref(), entry, installed, None))
                            }
                            None => {
                                // Strictly honor `CatalogRefreshPolicy::OnDemand`: on a cold global
                                // `get_snapshot(..., force_refresh: false)` without an explicit
                                // provider filter, return a lightweight stat-only placeholder
                                // instead of spawning external ACP CLI processes.
                                if !force_refresh
                                    && filter_providers.is_none()
                                    && provider.catalog_refresh() == CatalogRefreshPolicy::OnDemand
                                {
                                    let installed = provider.is_binary_installed().await;
                                    let placeholder_hash =
                                        sha256_hex(format!("on_demand:{pid}").as_bytes());
                                    Ok(self.enrich_entry(
                                        provider.as_ref(),
                                        ProviderSnapshotEntry {
                                            provider: pid,
                                            cache_key: entry_cache_key,
                                            content_hash: placeholder_hash,
                                            fetched_at: Utc::now()
                                                .to_rfc3339_opts(SecondsFormat::Millis, true),
                                            available: false,
                                            catalog: None,
                                            error: None,
                                            ref_only: false,
                                            binary_fingerprint: provider.binary_fingerprint(),
                                            label: None,
                                            description: None,
                                            docs_url: None,
                                            default_mode_id: None,
                                            enabled: true,
                                            requires_opt_in: false,
                                            requires_configuration: false,
                                            installed,
                                            has_installation_hooks: false,
                                            status: Some(
                                                if installed { "ready" } else { "unavailable" }
                                                    .to_owned(),
                                            ),
                                            diagnostic: None,
                                            extends: None,
                                            catalog_refresh: None,
                                        },
                                        installed,
                                        None,
                                    ))
                                } else {
                                    self.refresh_provider(
                                        provider.provider_id(),
                                        cwd,
                                        refresh_cancel,
                                    )
                                    .await
                                }
                            }
                        }
                    }
                });
                let results = futures_util::future::join_all(futs).await;
                results.into_iter().collect::<Result<Vec<_>, _>>()
            } => res?,
        };

        let etag = compute_combined_etag(&full_entries);
        if if_none_match == Some(etag.as_str()) {
            return Ok(ProvidersSnapshotResponse {
                cache_key,
                etag,
                not_modified: true,
                entries: Vec::new(),
            });
        }

        let entries = full_entries
            .into_iter()
            .map(|mut e| {
                if e.catalog.is_some() && known.contains(e.content_hash.as_str()) {
                    e.catalog = None;
                    e.ref_only = true;
                }
                e
            })
            .collect();

        Ok(ProvidersSnapshotResponse {
            cache_key,
            etag,
            not_modified: false,
            entries,
        })
    }

    /// Performs one staggered background tick covering ONLY `CatalogRefreshPolicy::Background`
    /// providers with `force: false` (never wakes `OnDemand` / ACP providers).
    pub async fn run_background_refresh_tick(&self, cancel: CancellationToken) -> Vec<String> {
        let bg_providers: Vec<Arc<dyn ProviderClient>> = self
            .all_providers()
            .into_iter()
            .filter(|p| p.catalog_refresh() == CatalogRefreshPolicy::Background)
            .collect();

        let mut checked = Vec::with_capacity(bg_providers.len());
        for (idx, provider) in bg_providers.into_iter().enumerate() {
            if idx > 0 && !self.stagger_step.is_zero() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(self.stagger_step) => {}
                }
            }
            if cancel.is_cancelled() {
                break;
            }
            let pid = provider.provider_id().to_owned();
            // Always force: false so valid cached entries (unchanged stat fingerprint) are kept.
            let cache_key = snapshot_cache_key_for_provider(provider.as_ref(), None);
            if self.get_valid_cached_entry(&provider, &cache_key).is_none() {
                let _ = self.refresh_provider(&pid, None, cancel.clone()).await;
            }
            checked.push(pid);
        }
        checked
    }

    /// Starts the single staggered background timer task for Direct (`Background`) providers.
    pub fn start_background_refresh_loop(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(this.background_interval) => {
                        let _ = this.run_background_refresh_tick(cancel.clone()).await;
                    }
                }
            }
        })
    }

    fn provider_semaphore(&self, provider_id: &str) -> Arc<Semaphore> {
        let mut guard = self.semaphores.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(provider_id.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_CONCURRENT_PROBES_PER_PROVIDER)))
            .clone()
    }

    fn enrich_entry(
        &self,
        provider: &dyn ProviderClient,
        mut entry: ProviderSnapshotEntry,
        installed: bool,
        diagnostic: Option<String>,
    ) -> ProviderSnapshotEntry {
        let pid = provider.provider_id();
        let parent_id = provider.parent_provider_id();
        let manifest = builtin_provider_manifest(pid)
            .or_else(|| parent_id.and_then(builtin_provider_manifest));
        let enabled = self.effective_enabled(provider);

        let label = if provider.label() != pid {
            provider.label().to_owned()
        } else if let Some(ref mf) = manifest {
            if parent_id.is_some() {
                pid.to_owned()
            } else {
                mf.label.to_owned()
            }
        } else {
            pid.to_owned()
        };
        let description = if !provider.description().is_empty() {
            provider.description().to_owned()
        } else {
            manifest
                .as_ref()
                .map(|mf| mf.description.to_owned())
                .unwrap_or_default()
        };
        let docs_url = provider.docs_url().map(ToOwned::to_owned).or_else(|| {
            manifest
                .as_ref()
                .and_then(|mf| mf.docs_url.map(ToOwned::to_owned))
        });
        let canonical = normalize_provider_id(pid);
        let pref_default_mode = {
            let guard = self.preferences.read().unwrap_or_else(|e| e.into_inner());
            guard
                .overrides
                .get(canonical)
                .or_else(|| guard.overrides.get(pid))
                .and_then(|o| o.default_mode.clone())
                .filter(|m| !m.trim().is_empty())
        };
        let default_mode_id = pref_default_mode
            .or_else(|| {
                manifest
                    .as_ref()
                    .and_then(|mf| mf.default_mode_id.map(ToOwned::to_owned))
            })
            .or_else(|| provider.default_mode_id().map(ToOwned::to_owned));

        entry.label = Some(label);
        if !description.is_empty() {
            entry.description = Some(description);
        }
        entry.docs_url = docs_url;
        entry.default_mode_id = default_mode_id;
        entry.enabled = enabled;
        entry.requires_opt_in = provider.requires_opt_in();
        entry.requires_configuration = provider.requires_configuration();
        entry.installed = installed;
        entry.has_installation_hooks = provider.installation().is_some();
        entry.extends = parent_id.map(ToOwned::to_owned);
        entry.catalog_refresh = Some(provider.catalog_refresh());
        if entry.diagnostic.is_none() {
            entry.diagnostic = diagnostic;
        }
        if entry.status.is_none() {
            entry.status = Some(
                if !enabled {
                    "unavailable"
                } else if entry.error.is_some() {
                    "error"
                } else if entry.available || installed {
                    "ready"
                } else {
                    "unavailable"
                }
                .to_owned(),
            );
        }
        entry
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn canonical_rank(id: &str) -> usize {
    let canonical = normalize_provider_id(id);
    if canonical == "mock" || canonical == "mock-slow" {
        return 10_000;
    }
    CANONICAL_DISPLAY_ORDER
        .iter()
        .position(|&c| c == canonical)
        .unwrap_or(1_000)
}

fn sort_providers_with_order(
    mut list: Vec<Arc<dyn ProviderClient>>,
    order: &[String],
) -> Vec<Arc<dyn ProviderClient>> {
    let explicit_pos: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(idx, id)| (id.as_str(), idx))
        .collect();

    list.sort_by(|a, b| {
        let a_id = a.provider_id();
        let b_id = b.provider_id();
        let a_explicit = explicit_pos
            .get(a_id)
            .or_else(|| explicit_pos.get(normalize_provider_id(a_id)))
            .copied();
        let b_explicit = explicit_pos
            .get(b_id)
            .or_else(|| explicit_pos.get(normalize_provider_id(b_id)))
            .copied();

        match (a_explicit, b_explicit) {
            (Some(ai), Some(bi)) => ai.cmp(&bi),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => {
                let a_base = a.parent_provider_id().unwrap_or(a_id);
                let b_base = b.parent_provider_id().unwrap_or(b_id);
                let ra = canonical_rank(a_base);
                let rb = canonical_rank(b_base);
                ra.cmp(&rb)
                    .then_with(|| {
                        let a_is_derived = a.parent_provider_id().is_some();
                        let b_is_derived = b.parent_provider_id().is_some();
                        a_is_derived.cmp(&b_is_derived)
                    })
                    .then_with(|| a_id.cmp(b_id))
            }
        }
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{
        AgentCapabilityFlags, AgentModelDefinition, AgentPersistenceHandle, AgentProviderError,
        AgentSession, AgentSessionConfig, BoxFuture, ProviderCatalog,
    };
    use crate::daemon_config::ProviderPreferenceEntry;
    use std::collections::BTreeMap;

    struct DummyProvider {
        id: &'static str,
        name: &'static str,
    }

    impl ProviderClient for DummyProvider {
        fn provider_id(&self) -> &str {
            self.id
        }

        fn label(&self) -> &str {
            self.name
        }

        fn capabilities(&self) -> AgentCapabilityFlags {
            AgentCapabilityFlags::default()
        }

        fn is_available(&self) -> BoxFuture<'_, bool> {
            Box::pin(async { true })
        }

        fn fetch_catalog(
            &self,
            _cwd: Option<&str>,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
            let provider = self.id.to_owned();
            Box::pin(async move {
                Ok(ProviderCatalog {
                    provider,
                    available: true,
                    capabilities: AgentCapabilityFlags::default(),
                    models: vec![],
                    modes: vec![],
                    slash_commands: vec![],
                    controls: vec![],
                })
            })
        }

        fn diagnostic(&self) -> BoxFuture<'_, String> {
            Box::pin(async { "ok".to_owned() })
        }

        fn create_session(
            &self,
            _config: AgentSessionConfig,
        ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
            let provider = self.id.to_owned();
            Box::pin(async move {
                Err(AgentProviderError::Unsupported {
                    provider,
                    message: "dummy".to_owned(),
                })
            })
        }

        fn resume_session(
            &self,
            _handle: AgentPersistenceHandle,
            _config: AgentSessionConfig,
        ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
            let provider = self.id.to_owned();
            Box::pin(async move {
                Err(AgentProviderError::Unsupported {
                    provider,
                    message: "dummy".to_owned(),
                })
            })
        }
    }

    #[test]
    fn manifest_decorates_modes_and_preserves_canonical_aliases() {
        let manifest = builtin_provider_manifest("claude").expect("claude manifest");
        assert_eq!(manifest.label, "Claude");
        assert_eq!(manifest.default_mode_id, Some("auto"));
        assert!(builtin_provider_manifest("traecli").is_some());
        assert!(builtin_provider_manifest("muse").is_some());

        let mut catalog = ProviderCatalog {
            provider: "claude".to_owned(),
            available: true,
            capabilities: AgentCapabilityFlags::default(),
            models: vec![AgentModelDefinition {
                id: "sonnet".to_owned(),
                label: "Sonnet".to_owned(),
                provider: "claude".to_owned(),
                aliases: vec![],
                description: None,
                is_default: Some(true),
                is_selectable: Some(true),
                thinking_options: vec![],
                default_thinking_option_id: None,
                metadata: BTreeMap::new(),
            }],
            modes: vec![AgentModeDefinition {
                id: "bypassPermissions".to_owned(),
                label: "Bypass Permissions".to_owned(),
                description: None,
                ..Default::default()
            }],
            slash_commands: vec![],
            controls: vec![],
        };
        let claude = DummyProvider {
            id: "claude",
            name: "Claude Code",
        };
        decorate_catalog_modes(&claude, &mut catalog);
        let mode = &catalog.modes[0];
        assert_eq!(mode.icon.as_deref(), Some("ShieldOff"));
        assert_eq!(mode.color_tier.as_deref(), Some("dangerous"));
        assert_eq!(mode.permission_tier.as_deref(), Some("dangerous"));
        assert_eq!(mode.is_unattended, Some(true));
    }

    #[tokio::test]
    async fn snapshot_manager_supports_aliases_order_and_preference_overrides() {
        let trae: Arc<dyn ProviderClient> = Arc::new(DummyProvider {
            id: "trae",
            name: "Trae",
        });
        let kimi: Arc<dyn ProviderClient> = Arc::new(DummyProvider {
            id: "kimi",
            name: "Kimi",
        });
        let omp: Arc<dyn ProviderClient> = Arc::new(DummyProvider {
            id: "omp",
            name: "oh-my-pi",
        });
        let mgr = ProviderSnapshotManager::new(vec![trae, kimi, omp]);

        assert!(mgr.get_provider("traecli").is_some());
        assert_eq!(mgr.get_provider("traecli").unwrap().provider_id(), "trae");

        let mut overrides = BTreeMap::new();
        overrides.insert(
            "kimi".to_owned(),
            ProviderPreferenceEntry {
                enabled: Some(false),
                ..Default::default()
            },
        );
        mgr.set_preferences(ProviderPreferences {
            order: vec!["trae".to_owned(), "omp".to_owned()],
            overrides,
        });

        let enabled_ids: Vec<String> = mgr
            .all_providers()
            .into_iter()
            .filter(|p| mgr.effective_enabled(p.as_ref()))
            .map(|p| p.provider_id().to_owned())
            .collect();
        assert_eq!(enabled_ids, vec!["trae", "omp"]);

        let snap = mgr
            .get_snapshot(None, None, &[], None, true, CancellationToken::new())
            .await
            .expect("snapshot ok");
        let ids: Vec<String> = snap.entries.into_iter().map(|e| e.provider).collect();
        assert_eq!(ids, vec!["trae", "omp", "kimi"]);
        assert_eq!(mgr.preferences().order, vec!["trae", "omp"]);
    }

    struct StaleDefaultModeProvider {
        id: &'static str,
        adapter_default: &'static str,
    }

    impl ProviderClient for StaleDefaultModeProvider {
        fn provider_id(&self) -> &str {
            self.id
        }

        fn default_mode_id(&self) -> Option<&str> {
            Some(self.adapter_default)
        }

        fn capabilities(&self) -> AgentCapabilityFlags {
            AgentCapabilityFlags::default()
        }

        fn is_available(&self) -> BoxFuture<'_, bool> {
            Box::pin(async { true })
        }

        fn fetch_catalog(
            &self,
            _cwd: Option<&str>,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
            let provider = self.id.to_owned();
            Box::pin(async move {
                Ok(ProviderCatalog {
                    provider,
                    available: true,
                    capabilities: AgentCapabilityFlags::default(),
                    models: vec![],
                    modes: vec![],
                    slash_commands: vec![],
                    controls: vec![],
                })
            })
        }

        fn diagnostic(&self) -> BoxFuture<'_, String> {
            Box::pin(async { "ok".to_owned() })
        }

        fn create_session(
            &self,
            _config: AgentSessionConfig,
        ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
            let provider = self.id.to_owned();
            Box::pin(async move {
                Err(AgentProviderError::Unsupported {
                    provider,
                    message: "dummy".to_owned(),
                })
            })
        }

        fn resume_session(
            &self,
            _handle: AgentPersistenceHandle,
            _config: AgentSessionConfig,
        ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
            let provider = self.id.to_owned();
            Box::pin(async move {
                Err(AgentProviderError::Unsupported {
                    provider,
                    message: "dummy".to_owned(),
                })
            })
        }
    }

    #[tokio::test]
    async fn default_mode_id_prefers_preference_then_manifest_then_adapter() {
        let claude: Arc<dyn ProviderClient> = Arc::new(StaleDefaultModeProvider {
            id: "claude",
            adapter_default: "default",
        });
        let codex: Arc<dyn ProviderClient> = Arc::new(StaleDefaultModeProvider {
            id: "codex",
            adapter_default: "auto",
        });
        let antigravity: Arc<dyn ProviderClient> = Arc::new(StaleDefaultModeProvider {
            id: "antigravity",
            adapter_default: "default",
        });
        let custom: Arc<dyn ProviderClient> = Arc::new(StaleDefaultModeProvider {
            id: "custom-acp",
            adapter_default: "agent",
        });

        let mgr = ProviderSnapshotManager::new(vec![claude, codex, antigravity, custom]);
        let snap = mgr
            .get_snapshot(None, None, &[], None, true, CancellationToken::new())
            .await
            .expect("snapshot ok");

        let mode_for = |id: &str| {
            snap.entries
                .iter()
                .find(|e| e.provider == id)
                .and_then(|e| e.default_mode_id.clone())
        };
        assert_eq!(mode_for("claude").as_deref(), Some("auto"));
        assert_eq!(mode_for("codex").as_deref(), Some("auto-review"));
        assert_eq!(mode_for("antigravity").as_deref(), Some("full-access"));
        assert_eq!(mode_for("custom-acp").as_deref(), Some("agent"));

        let mut overrides = BTreeMap::new();
        overrides.insert(
            "claude".to_owned(),
            ProviderPreferenceEntry {
                default_mode: Some("plan".to_owned()),
                ..Default::default()
            },
        );
        mgr.set_preferences(ProviderPreferences {
            order: vec![],
            overrides,
        });

        let snap_override = mgr
            .get_snapshot(None, None, &[], None, true, CancellationToken::new())
            .await
            .expect("snapshot ok");
        let claude_mode = snap_override
            .entries
            .iter()
            .find(|e| e.provider == "claude")
            .and_then(|e| e.default_mode_id.as_deref());
        assert_eq!(claude_mode, Some("plan"));
    }
}
