//! `TerminalService`: detached `lyrel-terminal-worker` adoption/launch, protocol version
//! classification, hard 2-worker cap, `keepTerminals` restart takeover, profiles,
//! activity tracking, opt-in hook env injection, `Resize (0x03)` ownership arbitration,
//! and multiplexed replay/output event routing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_plugin_sdk::hooks::PluginHookName;
use lyrel_protocol::binary::terminal::TerminalResizeIntent;
use lyrel_terminal_worker::TERMINAL_WORKER_PROTOCOL_VERSION;
use lyrel_terminal_worker::framing::{
    CommandZonePhase, ControlMessage, FrameKind, ProgramStatusEvent, PtyBinaryFrame,
    ReplayBinaryFrame, TerminalInfo,
};
use lyrel_terminal_worker::launcher::{LaunchConfig, launch_detached_worker};
use lyrel_terminal_worker::palette::TerminalPaletteSpec;
use lyrel_terminal_worker::records::{
    SystemProcessInspector, read_active_record, reap_stale_records, records_dir,
};
use lyrel_terminal_worker::replay::CAP_TERMINAL_CHUNKED_REPLAY;
use lyrel_terminal_worker::self_copy::reap_stale_self_copies;
use lyrel_terminal_worker::versioning::{
    VersionClass, WorkerSlotState, check_worker_cap, classify_protocol_version,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};

use crate::atomic_fs::{read_file_with_retry, write_json_atomic};
use crate::plugins::hooks::PluginHookDispatcher;

use super::activity::{
    ActivityError, ActivityTransition, TerminalActivitySnapshot, TerminalActivityTracker,
};
use super::hooks::build_terminal_hook_env;
use super::profiles::{
    TerminalDaemonConfig, TerminalProfile, TerminalProfileError, TerminalProfileStore,
};
use super::worker_ipc_client::{WORKER_RPC_TIMEOUT, WorkerConnection};

/// Errors returned by [`TerminalService`].
#[derive(Debug, Error)]
pub enum TerminalServiceError {
    /// Profile lookup or validation error.
    #[error(transparent)]
    Profile(#[from] TerminalProfileError),
    /// Activity error.
    #[error(transparent)]
    Activity(#[from] ActivityError),
    /// Requested terminal was not found.
    #[error("terminal not found: {0}")]
    NotFound(String),
    /// Worker reported an incompatible newer or invalid protocol version.
    #[error("terminal worker incompatible: {0}")]
    IncompatibleWorker(String),
    /// Per-`$LYREL_HOME` hard cap of 2 workers was reached.
    #[error("terminal worker cap reached: {0}")]
    CapReached(String),
    /// Attempted to create a terminal on a draining (`previous`) worker.
    #[error("terminal worker is draining and cannot create new terminals")]
    Draining,
    /// Underlying worker launch, IPC, or remote error.
    #[error("terminal worker error [{code}]: {message}")]
    Worker {
        /// Stable machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },
    /// Timed out waiting for a worker response.
    #[error("terminal worker request timed out")]
    Timeout,
}

impl TerminalServiceError {
    /// Returns the stable machine-readable error code surfaced over Session RPC.
    pub fn code(&self) -> &str {
        match self {
            Self::Profile(err) => err.code(),
            Self::Activity(ActivityError::UnknownTerminal(_)) => "terminal_not_found",
            Self::Activity(ActivityError::InvalidEvent(_)) => "invalid_activity_event",
            Self::NotFound(_) => "terminal_not_found",
            Self::IncompatibleWorker(_) => lyrel_terminal_worker::ERR_TERMINAL_WORKER_INCOMPATIBLE,
            Self::CapReached(_) => lyrel_terminal_worker::ERR_TERMINAL_WORKER_CAP_REACHED,
            Self::Draining => lyrel_terminal_worker::ERR_TERMINAL_WORKER_DRAINING,
            Self::Worker { code, .. } => code.as_str(),
            Self::Timeout => "terminal_worker_timeout",
        }
    }
}

/// Public daemon descriptor for a managed terminal (returned in RPC lists/events).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonTerminalInfo {
    /// Stable domain terminal identifier.
    pub terminal_id: String,
    /// Owning worker record ID.
    pub worker_record_id: String,
    /// Worker binary frame slot.
    pub worker_slot: u32,
    /// Display title.
    pub title: String,
    /// Child OS PID when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Current rows.
    pub rows: u16,
    /// Current columns.
    pub cols: u16,
    /// Working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Associated workspace ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Associated agent ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Terminal profile ID used to launch this terminal, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// ISO-8601 UTC creation timestamp.
    pub created_at: String,
    /// Whether the PTY process is currently alive.
    pub alive: bool,
    /// Exit code once terminated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Latest output revision reported by the worker.
    pub latest_revision: u64,
    /// Current tracked activity state (`idle` / `working`).
    pub activity_state: String,
    /// Whether attention is currently required.
    pub requires_attention: bool,
    /// Specific attention reason (`finished` / `needs_input`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<String>,
    /// Exit code reported by the most recent OSC 133 `D` command finish, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit_code: Option<i32>,
    /// Optional stable program identifier from the primary OSC 7501 **Program status** record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_app: Option<String>,
    /// Optional blocked reason (`"permission"`, `"question"`, or `"auth"`) from OSC 7501.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_kind: Option<String>,
    /// Optional progress percentage (`0..=100`) from the primary OSC 7501 record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// Optional human-readable status message from the primary OSC 7501 record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
    /// Optional short status title from the primary OSC 7501 record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_title: Option<String>,
    /// WebSocket source ID currently owning terminal size, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_owner: Option<u64>,
}

/// Result returned by [`TerminalService::get_command_output`] for the most recent OSC 133 **Command zone**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonCommandOutput {
    /// Clean command output text (excluding prompt and command input), or `None` if unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Exit code reported by OSC 133 `D` when finished, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Whether the most recent command is currently still running.
    pub running: bool,
    /// Whether the command output was truncated by scrollback eviction.
    pub truncated: bool,
}

/// Parameters for creating a managed terminal via [`TerminalService::create_terminal`].
#[derive(Debug, Clone)]
pub struct CreateDaemonTerminalParams {
    /// Working directory path.
    pub cwd: String,
    /// Optional workspace identifier.
    pub workspace_id: Option<String>,
    /// Optional display name/title.
    pub name: Option<String>,
    /// Optional owning agent ID.
    pub agent_id: Option<String>,
    /// Optional startup command (`profile:<id>` selects a profile).
    pub command: Option<String>,
    /// Optional startup arguments.
    pub args: Option<Vec<String>>,
    /// Optional explicit terminal profile ID.
    pub profile_id: Option<String>,
    /// Initial rows (`>= 1`).
    pub rows: u16,
    /// Initial columns (`>= 1`).
    pub cols: u16,
}

/// Outcome of a `Resize (0x03)` ownership arbitration request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeOutcome {
    /// Whether the resize was applied to the underlying PTY.
    pub applied: bool,
    /// Current owning source ID after arbitration.
    pub owner: Option<u64>,
}

/// Events broadcast from [`TerminalService`] to WebSocket session forwarders.
#[derive(Debug, Clone)]
pub enum TerminalDaemonEvent {
    /// A terminal was created, adopted, renamed, resized, exited, killed, or changed activity/cwd.
    TerminalsChanged {
        terminal_id: String,
        cwd: Option<String>,
        previous_cwd: Option<String>,
        initial_cwd: Option<String>,
        workspace_id: Option<String>,
        terminal: Box<Option<DaemonTerminalInfo>>,
        removed: bool,
    },
    /// A terminal's PTY process exited.
    StreamExit {
        terminal_id: String,
        exit_code: Option<i32>,
        signal: Option<String>,
        revision: u64,
    },
    /// A terminal requires user attention (`finished` or `needs_input`).
    AttentionRequired {
        terminal_id: String,
        reason: String,
        activity: TerminalActivitySnapshot,
    },
    /// Raw live PTY output frame (`0x02`) tagged with domain `terminal_id`.
    BinaryOutput {
        terminal_id: String,
        frame: PtyBinaryFrame,
    },
}

/// One item streamed over a per-request replay channel from a worker.
#[derive(Debug, Clone)]
pub enum ReplayStreamItem {
    /// `snapshotReady` boundary metadata emitted before replay binary frames.
    SnapshotReady {
        replay_revision: u64,
        rows: u32,
        cols: u32,
        retained_history_lines: u64,
    },
    /// Binary replay frame (`0x05` Restore, `0x06` ReplayBegin, `0x07` ReplayData, `0x08` ReplayEnd).
    Frame(ReplayBinaryFrame),
    /// Worker returned an error while capturing replay.
    Error { code: String, message: String },
}

/// Configuration for [`TerminalService`].
#[derive(Debug, Clone)]
pub struct TerminalServiceConfig {
    /// Isolated `$LYREL_HOME`.
    pub home: PathBuf,
    /// Optional explicit worker executable override.
    pub worker_executable: Option<PathBuf>,
    /// Version string used for `<version>-<hash>` self-copy directory naming.
    pub version: String,
    /// Whether to self-copy the worker executable before launch (`true` by default).
    pub copied: bool,
}

impl TerminalServiceConfig {
    /// Creates a standard config rooted at `home`.
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            worker_executable: None,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            copied: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedTerminalMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initial_cwd: Option<String>,
}

pub(super) struct ManagedTerminalMeta {
    pub(super) info: TerminalInfo,
    pub(super) worker_record_id: String,
    pub(super) initial_cwd: Option<String>,
    pub(super) workspace_id: Option<String>,
    pub(super) agent_id: Option<String>,
    pub(super) profile_id: Option<String>,
    pub(super) size_owner: Option<u64>,
    pub(super) viewers: BTreeSet<u64>,
    pub(super) exited_confirmed: bool,
}

/// Top-level daemon service coordinating `lyrel-terminal-worker` processes, profiles,
/// activity tracking, and multiplexed terminal events.
pub struct TerminalService {
    config: Mutex<TerminalServiceConfig>,
    profiles: TerminalProfileStore,
    activity: Arc<TerminalActivityTracker>,
    activity_url: Mutex<Option<String>>,
    workers: Mutex<BTreeMap<String, Arc<WorkerConnection>>>,
    pub(super) terminals: Mutex<BTreeMap<String, ManagedTerminalMeta>>,
    persisted_meta: Mutex<BTreeMap<String, PersistedTerminalMeta>>,
    events_tx: broadcast::Sender<TerminalDaemonEvent>,
    launch_lock: tokio::sync::Mutex<()>,
    incompatible_worker_error: Mutex<Option<String>>,
    plugin_hooks: std::sync::RwLock<Option<Arc<PluginHookDispatcher>>>,
    self_weak: Mutex<std::sync::Weak<TerminalService>>,
}

impl TerminalService {
    /// Initializes a new [`TerminalService`] and adopts any live compatible workers in `home`.
    pub fn initialize(config: TerminalServiceConfig) -> Arc<Self> {
        let profiles = TerminalProfileStore::open(&config.home);
        let persisted_meta = load_persisted_terminal_meta(&config.home);
        let (events_tx, _) = broadcast::channel(2048);
        let svc = Arc::new(Self {
            config: Mutex::new(config),
            profiles,
            activity: Arc::new(TerminalActivityTracker::new()),
            activity_url: Mutex::new(None),
            workers: Mutex::new(BTreeMap::new()),
            terminals: Mutex::new(BTreeMap::new()),
            persisted_meta: Mutex::new(persisted_meta),
            events_tx,
            launch_lock: tokio::sync::Mutex::new(()),
            incompatible_worker_error: Mutex::new(None),
            plugin_hooks: std::sync::RwLock::new(None),
            self_weak: Mutex::new(std::sync::Weak::new()),
        });
        *svc.self_weak.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&svc);
        // Best-effort adoption on startup (instant when no records directory exists).
        let _ = svc.adopt_existing_workers();
        svc
    }

    /// Attaches the plugin lifecycle hook dispatcher for `terminal.create.before`.
    pub fn set_plugin_hooks(&self, hooks: Arc<PluginHookDispatcher>) {
        *self.plugin_hooks.write().unwrap_or_else(|e| e.into_inner()) = Some(hooks);
    }

    fn plugin_hooks(&self) -> Option<Arc<PluginHookDispatcher>> {
        self.plugin_hooks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Sets the HTTP endpoint URL used for `LYREL_TERMINAL_ACTIVITY_URL` injection.
    pub fn set_activity_url(&self, url: String) {
        *self.activity_url.lock().unwrap_or_else(|e| e.into_inner()) = Some(url);
    }

    /// Returns the configured activity endpoint URL, if bound.
    pub fn activity_url(&self) -> Option<String> {
        self.activity_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Overrides the worker executable path used when launching a new detached worker.
    pub fn set_worker_executable(&self, path: PathBuf) {
        self.config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .worker_executable = Some(path);
    }

    /// Subscribes to live terminal daemon events (`TerminalsChanged`, `BinaryOutput`, `StreamExit`, `AttentionRequired`).
    pub fn subscribe_events(&self) -> broadcast::Receiver<TerminalDaemonEvent> {
        self.events_tx.subscribe()
    }

    /// Accesses the shared [`TerminalActivityTracker`].
    pub fn activity(&self) -> &Arc<TerminalActivityTracker> {
        &self.activity
    }

    /// Accesses the persisted [`TerminalProfileStore`].
    pub fn profiles(&self) -> &TerminalProfileStore {
        &self.profiles
    }

    /// Returns the persisted terminal daemon configuration (`enableTerminalAgentHooks`).
    pub fn daemon_config(&self) -> TerminalDaemonConfig {
        self.profiles.config()
    }

    /// Updates `daemon.enableTerminalAgentHooks` (opt-in, defaults to `false`).
    pub fn set_enable_terminal_agent_hooks(
        &self,
        enabled: bool,
    ) -> Result<TerminalDaemonConfig, TerminalServiceError> {
        Ok(self.profiles.set_enable_terminal_agent_hooks(enabled)?)
    }

    /// Lists all effective terminal profiles (built-in bash/zsh/fish/PowerShell + custom).
    pub fn list_profiles(&self) -> Vec<TerminalProfile> {
        self.profiles.list()
    }

    /// Returns one terminal profile by ID.
    pub fn get_profile(&self, id: &str) -> Option<TerminalProfile> {
        self.profiles.get(id)
    }

    /// Validates and persists a custom terminal profile.
    pub fn upsert_profile(
        &self,
        profile: TerminalProfile,
    ) -> Result<TerminalProfile, TerminalServiceError> {
        Ok(self.profiles.upsert(profile)?)
    }

    /// Deletes a custom terminal profile (rejects deleting built-ins).
    pub fn delete_profile(&self, id: &str) -> Result<bool, TerminalServiceError> {
        Ok(self.profiles.delete(id)?)
    }

    /// Scans `$LYREL_HOME/terminal-worker/records/`, reaps stale records without signaling,
    /// classifies protocol versions, adopts `current`/`previous` workers, shuts down `obsolete`
    /// workers, refuses `newer` workers, and removes unreferenced stale self-copy directories.
    pub fn adopt_existing_workers(&self) -> Result<usize, TerminalServiceError> {
        let home = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .home
            .clone();
        let report = reap_stale_records(
            &home,
            TERMINAL_WORKER_PROTOCOL_VERSION,
            &SystemProcessInspector,
        )
        .map_err(|err| TerminalServiceError::Worker {
            code: "worker_reap_failed".to_owned(),
            message: err.to_string(),
        })?;
        let _ = reap_stale_self_copies(&home, &report.referenced_copy_dirs);

        let mut adopted_count = 0usize;
        let weak = self
            .self_weak
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        for entry in report.surviving {
            if !matches!(entry.state, WorkerSlotState::Active(_)) {
                continue;
            }
            let Some(pid) = entry.pid else {
                continue;
            };
            let Ok(Some(record)) = read_active_record(&home, pid) else {
                continue;
            };
            let class = classify_protocol_version(
                Some(record.protocol_version),
                TERMINAL_WORKER_PROTOCOL_VERSION,
            );
            match class {
                VersionClass::Newer => {
                    *self
                        .incompatible_worker_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(format!(
                        "worker protocol version v{} is newer than daemon v{TERMINAL_WORKER_PROTOCOL_VERSION}",
                        record.protocol_version
                    ));
                }
                VersionClass::Obsolete => {
                    if let Ok(conn) = WorkerConnection::connect(
                        &record,
                        class,
                        self.events_tx.clone(),
                        weak.clone(),
                    ) {
                        conn.shutdown_worker_sync("obsolete_protocol_version");
                    }
                }
                VersionClass::Current | VersionClass::Previous => {
                    let already_connected = self
                        .workers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&record.record_id)
                        .is_some_and(|w| !w.is_closed());
                    if already_connected {
                        continue;
                    }
                    let Ok(conn) = WorkerConnection::connect(
                        &record,
                        class,
                        self.events_tx.clone(),
                        weak.clone(),
                    ) else {
                        continue;
                    };
                    let _ = conn.send_control(&ControlMessage::SetCapabilities {
                        capabilities: vec![CAP_TERMINAL_CHUNKED_REPLAY.to_owned()],
                        catch_up_on_slow: true,
                    });
                    // Populate initial terminal inventory from the worker's record snapshot,
                    // restoring workspace/agent/profile associations across `keepTerminals: true` restarts.
                    {
                        let mut slot_map =
                            conn.slot_to_id.lock().unwrap_or_else(|e| e.into_inner());
                        let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                        let saved = self
                            .persisted_meta
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        for t in &record.terminals {
                            slot_map.insert(t.terminal_slot, t.terminal_id.clone());
                            let is_new = !terms.contains_key(&t.terminal_id);
                            self.activity.register_or_get_token(&t.terminal_id);
                            if is_new
                                && (!t.program_statuses.is_empty() || t.last_exit_code.is_some())
                            {
                                self.activity.restore_worker_state(
                                    &t.terminal_id,
                                    &t.program_statuses,
                                    t.last_exit_code,
                                );
                            }
                            let meta_restored =
                                saved.get(&t.terminal_id).cloned().unwrap_or_default();
                            terms
                                .entry(t.terminal_id.clone())
                                .and_modify(|existing| {
                                    if !t.alive {
                                        existing.exited_confirmed = true;
                                    }
                                    if existing.workspace_id.is_none() {
                                        existing.workspace_id = meta_restored.workspace_id.clone();
                                    }
                                    if existing.agent_id.is_none() {
                                        existing.agent_id = meta_restored.agent_id.clone();
                                    }
                                    if existing.profile_id.is_none() {
                                        existing.profile_id = meta_restored.profile_id.clone();
                                    }
                                    if existing.initial_cwd.is_none() {
                                        existing.initial_cwd = meta_restored
                                            .initial_cwd
                                            .clone()
                                            .or_else(|| t.cwd.clone());
                                    }
                                })
                                .or_insert_with(|| ManagedTerminalMeta {
                                    exited_confirmed: !t.alive,
                                    initial_cwd: meta_restored
                                        .initial_cwd
                                        .or_else(|| t.cwd.clone()),
                                    info: t.clone(),
                                    worker_record_id: record.record_id.clone(),
                                    workspace_id: meta_restored.workspace_id,
                                    agent_id: meta_restored.agent_id,
                                    profile_id: meta_restored.profile_id,
                                    size_owner: None,
                                    viewers: BTreeSet::new(),
                                });
                        }
                    }
                    self.workers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(record.record_id.clone(), conn);
                    adopted_count += 1;
                }
            }
        }
        Ok(adopted_count)
    }

    /// Returns a live `Current` worker, adopting an existing one or launching a new detached worker.
    async fn ensure_current_worker(&self) -> Result<Arc<WorkerConnection>, TerminalServiceError> {
        if let Some(existing) = self.find_live_current_worker() {
            return Ok(existing);
        }
        let _guard = self.launch_lock.lock().await;
        if let Some(existing) = self.find_live_current_worker() {
            return Ok(existing);
        }

        let _ = self.adopt_existing_workers();
        if let Some(existing) = self.find_live_current_worker() {
            return Ok(existing);
        }
        if let Some(reason) = self.incompatible_worker_error() {
            return Err(TerminalServiceError::Worker {
                code: "terminal_worker_incompatible".to_owned(),
                message: reason,
            });
        }

        let cfg_snapshot = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let report = reap_stale_records(
            &cfg_snapshot.home,
            TERMINAL_WORKER_PROTOCOL_VERSION,
            &SystemProcessInspector,
        )
        .map_err(|err| TerminalServiceError::Worker {
            code: "worker_reap_failed".to_owned(),
            message: err.to_string(),
        })?;
        check_worker_cap(&report.surviving)
            .map_err(|err| TerminalServiceError::CapReached(err.to_string()))?;

        let exe = resolve_worker_executable(cfg_snapshot.worker_executable.as_deref());
        let mut launch_cfg = LaunchConfig::new(cfg_snapshot.home.clone()).map_err(|err| {
            TerminalServiceError::Worker {
                code: "worker_launch_failed".to_owned(),
                message: err.to_string(),
            }
        })?;
        launch_cfg.source_exe = exe;
        launch_cfg.version = cfg_snapshot.version;
        launch_cfg.copied = cfg_snapshot.copied;

        let launched = tokio::task::spawn_blocking(move || launch_detached_worker(&launch_cfg))
            .await
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_launch_failed".to_owned(),
                message: err.to_string(),
            })?
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_launch_failed".to_owned(),
                message: err.to_string(),
            })?;

        let record = read_active_record(&cfg_snapshot.home, launched.pid)
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_record_failed".to_owned(),
                message: err.to_string(),
            })?
            .ok_or_else(|| TerminalServiceError::Worker {
                code: "worker_record_missing".to_owned(),
                message: format!("active record missing for worker pid {}", launched.pid),
            })?;

        let weak = self
            .self_weak
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let conn = WorkerConnection::connect(
            &record,
            VersionClass::Current,
            self.events_tx.clone(),
            weak,
        )?;
        let _ = conn
            .rpc(
                ControlMessage::SetCapabilities {
                    capabilities: vec![CAP_TERMINAL_CHUNKED_REPLAY.to_owned()],
                    catch_up_on_slow: true,
                },
                |w, tx| w.set_caps.push_back(tx),
            )
            .await;

        self.workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(record.record_id.clone(), Arc::clone(&conn));
        Ok(conn)
    }

    fn find_live_current_worker(&self) -> Option<Arc<WorkerConnection>> {
        let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers
            .values()
            .find(|w| w.class == VersionClass::Current && !w.is_closed())
            .cloned()
    }

    /// Returns `true` when `$LYREL_HOME/terminal-worker/records/` contains any record file
    /// that does not correspond to an already-connected live worker PID.
    ///
    /// Avoids invoking `reap_stale_records` (which runs a Windows WMI subprocess probe per
    /// active record) on every `list_terminals` call once workers are already adopted.
    fn has_unadopted_worker_records(&self) -> bool {
        let home = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .home
            .clone();
        let Ok(entries) = std::fs::read_dir(records_dir(&home)) else {
            return false;
        };
        let connected_pids: BTreeSet<u32> = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|w| !w.is_closed())
            .map(|w| w.pid)
            .collect();
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                return true;
            };
            let Some(stem) = name.strip_suffix(".json") else {
                return true;
            };
            match stem.parse::<u32>() {
                Ok(pid) if connected_pids.contains(&pid) => continue,
                _ => return true,
            }
        }
        false
    }

    /// Lists all terminals across connected workers (optionally filtered by `cwd`/`workspace_id`).
    pub async fn list_terminals(
        &self,
        cwd_filter: Option<&str>,
        workspace_filter: Option<&str>,
    ) -> Result<Vec<DaemonTerminalInfo>, TerminalServiceError> {
        if self.has_unadopted_worker_records() {
            let weak = self
                .self_weak
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(svc) = weak.upgrade() {
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = svc.adopt_existing_workers();
                })
                .await;
            } else {
                let _ = self.adopt_existing_workers();
            }
        }
        let workers: Vec<Arc<WorkerConnection>> = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|w| !w.is_closed())
            .cloned()
            .collect();

        for conn in workers {
            if let Ok(ControlMessage::ListTerminalsResult { terminals }) = conn
                .rpc(ControlMessage::ListTerminals, |w, tx| w.list.push_back(tx))
                .await
            {
                let mut map = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                let saved = self
                    .persisted_meta
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for t in terminals {
                    let is_new = !map.contains_key(&t.terminal_id);
                    self.activity.register_or_get_token(&t.terminal_id);
                    if is_new && (!t.program_statuses.is_empty() || t.last_exit_code.is_some()) {
                        self.activity.restore_worker_state(
                            &t.terminal_id,
                            &t.program_statuses,
                            t.last_exit_code,
                        );
                    }
                    let meta_restored = saved.get(&t.terminal_id).cloned().unwrap_or_default();
                    map.entry(t.terminal_id.clone())
                        .and_modify(|m| {
                            if !t.alive {
                                m.exited_confirmed = true;
                            }
                            m.info = t.clone();
                            if m.workspace_id.is_none() {
                                m.workspace_id = meta_restored.workspace_id.clone();
                            }
                            if m.agent_id.is_none() {
                                m.agent_id = meta_restored.agent_id.clone();
                            }
                            if m.profile_id.is_none() {
                                m.profile_id = meta_restored.profile_id.clone();
                            }
                            if m.initial_cwd.is_none() {
                                m.initial_cwd =
                                    meta_restored.initial_cwd.clone().or_else(|| t.cwd.clone());
                            }
                        })
                        .or_insert_with(|| ManagedTerminalMeta {
                            exited_confirmed: !t.alive,
                            initial_cwd: meta_restored.initial_cwd.or_else(|| t.cwd.clone()),
                            info: t,
                            worker_record_id: conn.record_id.clone(),
                            workspace_id: meta_restored.workspace_id,
                            agent_id: meta_restored.agent_id,
                            profile_id: meta_restored.profile_id,
                            size_owner: None,
                            viewers: BTreeSet::new(),
                        });
                }
            }
        }

        let normalized_cwd_filter = cwd_filter.map(normalize_cwd_for_match);
        let out = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|m| {
                normalized_cwd_filter.as_deref().is_none_or(|c| {
                    m.info
                        .cwd
                        .as_deref()
                        .is_some_and(|actual| cwd_matches(actual, c))
                })
            })
            .filter(|m| workspace_filter.is_none_or(|ws| m.workspace_id.as_deref() == Some(ws)))
            .map(|m| self.build_daemon_info(m))
            .collect();
        Ok(out)
    }

    /// Creates a new PTY terminal on a `Current` detached worker, applying profile templates
    /// and opt-in agent hook environment injection (`daemon.enableTerminalAgentHooks`).
    pub async fn create_terminal(
        &self,
        params: CreateDaemonTerminalParams,
    ) -> Result<DaemonTerminalInfo, TerminalServiceError> {
        let normalized_cwd = normalize_verbatim_cwd(&params.cwd);
        let resolved = self.profiles.resolve_launch(
            params.profile_id.as_deref(),
            params.command,
            params.args,
            Some(normalized_cwd),
            params.name,
        )?;
        let terminal_id = format!("term_{}", uuid::Uuid::new_v4().simple());
        let mut env = resolved.env;

        let (command, args) = if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::TerminalCreateBefore,
                    json!({
                        "terminalId": terminal_id,
                        "workspaceId": params.workspace_id,
                        "agentId": params.agent_id,
                        "command": resolved.command,
                        "args": resolved.args,
                        "cwd": resolved.cwd,
                    }),
                    None,
                )
                .await
                .map_err(|err| TerminalServiceError::Worker {
                    code: err.code,
                    message: err.message,
                })?;
            for (k, v) in outcome.open_patch.env {
                env.insert(k, v);
            }
            if let Some(wrap) = outcome.wrap {
                let Some(inner_cmd) = resolved.command else {
                    return Err(TerminalServiceError::Worker {
                        code: crate::plugins::hooks::ERR_LAUNCH_WRAP_UNSUPPORTED.to_owned(),
                        message: "cannot apply launchWrap without an explicit terminal command"
                            .to_owned(),
                    });
                };
                let mut wrapped_args = wrap.args;
                wrapped_args.push(inner_cmd);
                wrapped_args.extend(resolved.args);
                (Some(wrap.program), wrapped_args)
            } else {
                (resolved.command, resolved.args)
            }
        } else {
            (resolved.command, resolved.args)
        };

        let worker = self.ensure_current_worker().await?;
        let token = self.activity.register_or_get_token(&terminal_id);

        if self.daemon_config().enable_terminal_agent_hooks {
            let activity_url = self.activity_url().unwrap_or_default();
            let hook_cli = resolve_hook_cli();
            let hook_env = build_terminal_hook_env(
                &terminal_id,
                &token,
                &activity_url,
                hook_cli.as_deref().unwrap_or(""),
            );
            env.extend(hook_env);
        }

        let resp = worker
            .rpc(
                ControlMessage::CreateTerminal {
                    terminal_id: Some(terminal_id.clone()),
                    command,
                    args,
                    cwd: resolved.cwd.clone(),
                    env,
                    cols: params.cols.max(1),
                    rows: params.rows.max(1),
                    title: resolved.title,
                },
                |w, tx| w.create.push_back(tx),
            )
            .await?;

        let created = match resp {
            ControlMessage::CreateTerminalResult { terminal } => terminal,
            other => {
                self.activity.remove(&terminal_id);
                return Err(TerminalServiceError::Worker {
                    code: "unexpected_response".to_owned(),
                    message: format!("unexpected createTerminal reply: {other:?}"),
                });
            }
        };

        let initial_cwd = created.cwd.clone();
        let meta = ManagedTerminalMeta {
            exited_confirmed: !created.alive,
            initial_cwd: initial_cwd.clone(),
            info: created,
            worker_record_id: worker.record_id.clone(),
            workspace_id: params.workspace_id.clone(),
            agent_id: params.agent_id.clone(),
            profile_id: resolved.profile_id.clone(),
            size_owner: None,
            viewers: BTreeSet::new(),
        };
        let daemon_info = self.build_daemon_info(&meta);
        self.terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(terminal_id.clone(), meta);
        self.save_persisted_terminal_meta(
            &terminal_id,
            PersistedTerminalMeta {
                workspace_id: params.workspace_id.clone(),
                agent_id: params.agent_id.clone(),
                profile_id: resolved.profile_id,
                cwd: daemon_info.cwd.clone(),
                initial_cwd: initial_cwd.clone(),
            },
        );

        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id,
            cwd: daemon_info.cwd.clone(),
            previous_cwd: None,
            initial_cwd,
            workspace_id: daemon_info.workspace_id.clone(),
            terminal: Box::new(Some(daemon_info.clone())),
            removed: false,
        });
        Ok(daemon_info)
    }

    /// Renames a terminal via the frozen worker `setTitle` command.
    pub async fn rename_terminal(
        &self,
        terminal_id: &str,
        title: String,
    ) -> Result<DaemonTerminalInfo, TerminalServiceError> {
        let worker = self.worker_for_terminal(terminal_id)?;
        let resp = worker
            .rpc(
                ControlMessage::SetTitle {
                    terminal_id: terminal_id.to_owned(),
                    title: title.clone(),
                },
                |w, tx| w.set_title.push_back(tx),
            )
            .await?;
        let applied_title = match resp {
            ControlMessage::SetTitleAck { title, .. } => title,
            other => {
                return Err(TerminalServiceError::Worker {
                    code: "unexpected_response".to_owned(),
                    message: format!("unexpected setTitle reply: {other:?}"),
                });
            }
        };
        let (daemon_info, initial_cwd) = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            meta.info.title = applied_title;
            (self.build_daemon_info(meta), meta.initial_cwd.clone())
        };
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: daemon_info.cwd.clone(),
            previous_cwd: None,
            initial_cwd,
            workspace_id: daemon_info.workspace_id.clone(),
            terminal: Box::new(Some(daemon_info.clone())),
            removed: false,
        });
        Ok(daemon_info)
    }

    /// Attaches a WS viewer to a terminal and opens a replay stream (`0x06`–`0x08` or legacy `0x05`).
    pub async fn subscribe_terminal(
        &self,
        terminal_id: &str,
        source_id: u64,
        chunked_replay: bool,
        max_history_lines: Option<usize>,
    ) -> Result<
        (
            DaemonTerminalInfo,
            u64,
            mpsc::UnboundedReceiver<ReplayStreamItem>,
        ),
        TerminalServiceError,
    > {
        let worker = self.worker_for_terminal(terminal_id)?;
        let resp = worker
            .rpc(
                ControlMessage::AttachTerminal {
                    terminal_id: terminal_id.to_owned(),
                },
                |w, tx| w.attach.push_back(tx),
            )
            .await?;
        let (terminal_info, latest_revision) = match resp {
            ControlMessage::AttachTerminalResult {
                terminal,
                latest_revision,
            } => (terminal, latest_revision),
            other => {
                return Err(TerminalServiceError::Worker {
                    code: "unexpected_response".to_owned(),
                    message: format!("unexpected attachTerminal reply: {other:?}"),
                });
            }
        };
        let worker_slot = terminal_info.terminal_slot;
        let daemon_info = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            if !terminal_info.alive {
                meta.exited_confirmed = true;
            }
            meta.info = terminal_info;
            meta.viewers.insert(source_id);
            self.build_daemon_info(meta)
        };
        let replay_rx = worker.request_replay_stream(
            terminal_id,
            worker_slot,
            chunked_replay,
            max_history_lines,
            false,
        )?;
        Ok((daemon_info, latest_revision, replay_rx))
    }

    /// Detaches a WS viewer and releases size ownership if held by `source_id`.
    pub fn unsubscribe_terminal(&self, terminal_id: &str, source_id: u64) {
        let should_detach = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let Some(meta) = terms.get_mut(terminal_id) else {
                return;
            };
            meta.viewers.remove(&source_id);
            if meta.size_owner == Some(source_id) {
                meta.size_owner = None;
            }
            meta.viewers.is_empty()
        };
        if should_detach && let Ok(worker) = self.worker_for_terminal(terminal_id) {
            let _ = worker.send_control(&ControlMessage::DetachTerminal {
                terminal_id: terminal_id.to_owned(),
            });
        }
    }

    /// Cleans up viewer subscriptions and size ownership when a physical WS connection closes.
    pub fn detach_source(&self, source_id: u64) {
        let to_detach: Vec<(String, String)> = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let mut list = Vec::new();
            for meta in terms.values_mut() {
                if meta.viewers.remove(&source_id) && meta.viewers.is_empty() {
                    list.push((meta.info.terminal_id.clone(), meta.worker_record_id.clone()));
                }
                if meta.size_owner == Some(source_id) {
                    meta.size_owner = None;
                }
            }
            list
        };
        for (tid, rec_id) in to_detach {
            if let Some(worker) = self
                .workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&rec_id)
                .cloned()
            {
                let _ = worker.send_control(&ControlMessage::DetachTerminal { terminal_id: tid });
            }
        }
    }

    /// Synchronizes a terminal's default color palette (`TerminalClientMessage::Palette`)
    /// to its owning **Terminal worker** so `OSC 10/11/12` queries return live theme RGB colors.
    pub fn set_palette(
        &self,
        terminal_id: &str,
        default_colors: &serde_json::Value,
    ) -> Result<(), TerminalServiceError> {
        let Some(palette) = TerminalPaletteSpec::from_wire_value(default_colors) else {
            return Ok(());
        };
        let worker = self.worker_for_terminal(terminal_id)?;
        worker.send_control(&ControlMessage::SetPalette {
            terminal_id: terminal_id.to_owned(),
            palette,
        })
    }

    /// Writes raw keyboard/stdin bytes directly into the terminal's worker `0x02` stream.
    pub fn write_input(&self, terminal_id: &str, data: &[u8]) -> Result<(), TerminalServiceError> {
        let (worker, slot) = self.worker_and_slot(terminal_id)?;
        worker.send_pty_input(slot, data)
    }

    /// Applies `last-interacting-client-wins` resize ownership arbitration:
    /// - `Claim`: claims size ownership for `source_id` and resizes PTY.
    /// - `Update`: resizes ONLY when unowned or already owned by `source_id`.
    /// - `None`: claims if currently unowned, otherwise updates only if owner matches.
    pub fn resize_terminal(
        &self,
        terminal_id: &str,
        source_id: u64,
        rows: u16,
        cols: u16,
        intent: Option<TerminalResizeIntent>,
    ) -> Result<ResizeOutcome, TerminalServiceError> {
        let rows = rows.max(1);
        let cols = cols.max(1);
        let (apply, owner, rec_id) = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            let (apply, next_owner) = match intent {
                Some(TerminalResizeIntent::Claim) => (true, Some(source_id)),
                Some(TerminalResizeIntent::Update) => {
                    if meta.size_owner.is_none() || meta.size_owner == Some(source_id) {
                        (true, meta.size_owner)
                    } else {
                        (false, meta.size_owner)
                    }
                }
                None => {
                    if meta.size_owner.is_none() || meta.size_owner == Some(source_id) {
                        (true, Some(source_id))
                    } else {
                        (false, meta.size_owner)
                    }
                }
            };
            meta.size_owner = next_owner;
            if apply {
                meta.info.rows = rows;
                meta.info.cols = cols;
            }
            (apply, next_owner, meta.worker_record_id.clone())
        };

        if apply {
            let worker = self
                .workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&rec_id)
                .cloned()
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            worker.send_control(&ControlMessage::Resize {
                terminal_id: terminal_id.to_owned(),
                cols,
                rows,
            })?;
        }
        Ok(ResizeOutcome {
            applied: apply,
            owner,
        })
    }

    /// Terminates a terminal via its owning worker and emits `terminals_changed`.
    pub async fn kill_terminal(
        &self,
        terminal_id: &str,
    ) -> Result<DaemonTerminalInfo, TerminalServiceError> {
        let worker = self.worker_for_terminal(terminal_id)?;
        let _ = worker
            .rpc(
                ControlMessage::KillTerminal {
                    terminal_id: terminal_id.to_owned(),
                },
                |w, tx| w.kill.push_back(tx),
            )
            .await?;
        let (removed_info, initial_cwd) = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            meta.info.alive = false;
            (self.build_daemon_info(meta), meta.initial_cwd.clone())
        };
        self.activity.remove(terminal_id);
        self.remove_persisted_terminal_meta(terminal_id);
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: removed_info.cwd.clone(),
            previous_cwd: None,
            initial_cwd,
            workspace_id: removed_info.workspace_id.clone(),
            terminal: Box::new(Some(removed_info.clone())),
            removed: true,
        });
        Ok(removed_info)
    }

    /// Terminates every terminal belonging to `workspace_id` or rooted at/inside `cwd` and waits
    /// until the worker confirms child/PTY teardown so directory locks are released on Windows.
    pub async fn kill_terminals_for_workspace(
        &self,
        workspace_id: &str,
        cwd: Option<&Path>,
    ) -> usize {
        let mut candidates = BTreeSet::new();
        if let Ok(all_terms) = self.list_terminals(None, None).await {
            for t in all_terms {
                let ws_match = t.workspace_id.as_deref() == Some(workspace_id);
                let cwd_match = cwd.is_some_and(|w| {
                    t.cwd
                        .as_deref()
                        .is_some_and(|tc| terminal_cwd_matches_or_is_under(tc, w))
                });
                if ws_match || cwd_match {
                    candidates.insert(t.terminal_id);
                }
            }
        }
        {
            let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let saved = self
                .persisted_meta
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (tid, meta) in terms.iter() {
                let saved_ws = saved.get(tid).and_then(|s| s.workspace_id.as_deref());
                let ws_match = meta.workspace_id.as_deref() == Some(workspace_id)
                    || saved_ws == Some(workspace_id);
                let cwd_match = cwd.is_some_and(|w| {
                    meta.info
                        .cwd
                        .as_deref()
                        .is_some_and(|tc| terminal_cwd_matches_or_is_under(tc, w))
                });
                if ws_match || cwd_match {
                    candidates.insert(tid.clone());
                }
            }
            for (tid, s) in saved.iter() {
                if s.workspace_id.as_deref() == Some(workspace_id) && terms.contains_key(tid) {
                    candidates.insert(tid.clone());
                }
            }
        }

        let mut killed = Vec::new();
        for tid in candidates {
            if self.kill_terminal(&tid).await.is_ok() {
                killed.push(tid);
            }
        }

        if !killed.is_empty() {
            // Wait until worker `TerminalExit` or `ListTerminals` confirms every killed terminal
            // has exited and dropped ConPTY handles (not merely `meta.info.alive == false`).
            let deadline = tokio::time::Instant::now() + Duration::from_millis(1200);
            loop {
                let unresolved: Vec<String> = {
                    let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                    let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
                    killed
                        .iter()
                        .filter(|tid| {
                            let Some(meta) = terms.get(tid.as_str()) else {
                                return false;
                            };
                            if meta.exited_confirmed {
                                return false;
                            }
                            workers
                                .get(&meta.worker_record_id)
                                .is_some_and(|w| !w.is_closed())
                        })
                        .cloned()
                        .collect()
                };
                if unresolved.is_empty() || tokio::time::Instant::now() >= deadline {
                    break;
                }

                let workers_snapshot: Vec<Arc<WorkerConnection>> = self
                    .workers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .filter(|w| !w.is_closed())
                    .cloned()
                    .collect();
                for conn in workers_snapshot {
                    if let Ok(ControlMessage::ListTerminalsResult { terminals }) = conn
                        .rpc(ControlMessage::ListTerminals, |w, tx| w.list.push_back(tx))
                        .await
                    {
                        let mut by_id = std::collections::HashMap::with_capacity(terminals.len());
                        for t in terminals {
                            by_id.insert(t.terminal_id.clone(), t);
                        }
                        let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                        for tid in &unresolved {
                            if let Some(meta) = terms.get_mut(tid)
                                && meta.worker_record_id == conn.record_id
                            {
                                match by_id.get(tid) {
                                    None => meta.exited_confirmed = true,
                                    Some(info) if !info.alive => {
                                        meta.info = info.clone();
                                        meta.exited_confirmed = true;
                                    }
                                    Some(_) => {}
                                }
                            }
                        }
                    }
                }

                let still_waiting = {
                    let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                    let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
                    killed.iter().any(|tid| {
                        terms.get(tid.as_str()).is_some_and(|m| {
                            !m.exited_confirmed
                                && workers
                                    .get(&m.worker_record_id)
                                    .is_some_and(|w| !w.is_closed())
                        })
                    })
                };
                if !still_waiting || tokio::time::Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }

            #[cfg(windows)]
            {
                // Yield briefly after ConPTY `ClosePseudoConsole` / `conhost.exe` release so
                // Windows kernel directory handles finish closing before worktree deletion.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        killed.len()
    }

    /// Captures a terminal's current screen + scrollback snapshot, slicing `[start..end]` lines.
    ///
    /// When `strip_ansi` is `true`, requests native `rio-vt` `FormatOptions::plain().with_scrollback(true)`
    /// output directly from the **Terminal worker** (unwrapping soft-wraps and trimming trailing blanks)
    /// without round-tripping through ANSI serialization + escape stripping.
    pub async fn capture_terminal(
        &self,
        terminal_id: &str,
        start: Option<i64>,
        end: Option<i64>,
        strip_ansi: bool,
    ) -> Result<String, TerminalServiceError> {
        let (worker, slot) = self.worker_and_slot(terminal_id)?;
        let mut rx = worker.request_replay_stream(terminal_id, slot, true, None, strip_ansi)?;
        let mut payload = Vec::new();
        while let Some(item) = tokio::time::timeout(WORKER_RPC_TIMEOUT, rx.recv())
            .await
            .map_err(|_| TerminalServiceError::Timeout)?
        {
            match item {
                ReplayStreamItem::SnapshotReady { .. } => {}
                ReplayStreamItem::Frame(frame) => match frame.kind {
                    FrameKind::ReplayBegin => {}
                    FrameKind::ReplayData => {
                        payload.extend_from_slice(&frame.data);
                    }
                    FrameKind::Restore => {
                        payload.extend_from_slice(&frame.data);
                        break;
                    }
                    FrameKind::ReplayEnd => {
                        break;
                    }
                    FrameKind::Control | FrameKind::PtyBinary => {}
                },
                ReplayStreamItem::Error { code, message } => {
                    return Err(TerminalServiceError::Worker { code, message });
                }
            }
        }
        let text = String::from_utf8_lossy(&payload).into_owned();
        Ok(slice_lines(&text, start, end))
    }

    /// Queries the clean output, exit code, running flag, and truncation flag of the most recent
    /// OSC 133 **Command zone** from the terminal's owning worker.
    pub async fn get_command_output(
        &self,
        terminal_id: &str,
    ) -> Result<DaemonCommandOutput, TerminalServiceError> {
        let worker = self.worker_for_terminal(terminal_id)?;
        let resp = worker
            .rpc(
                ControlMessage::GetCommandOutput {
                    terminal_id: terminal_id.to_owned(),
                },
                |w, tx| w.command_output.push_back(tx),
            )
            .await?;
        match resp {
            ControlMessage::GetCommandOutputResult {
                output,
                exit_code,
                running,
                truncated,
                ..
            } => Ok(DaemonCommandOutput {
                output,
                exit_code,
                running,
                truncated,
            }),
            other => Err(TerminalServiceError::Worker {
                code: "unexpected_worker_response".to_owned(),
                message: format!("unexpected getCommandOutput response: {other:?}"),
            }),
        }
    }

    /// Records a validated activity event from `POST /api/terminal-activity` and broadcasts
    /// `terminal_attention_required` / `terminals_changed` events as needed.
    pub fn record_activity_event(
        &self,
        terminal_id: &str,
        event: &str,
    ) -> Result<ActivityTransition, TerminalServiceError> {
        let transition = self.activity.record_event(terminal_id, event)?;
        self.emit_activity_transition(terminal_id, &transition);
        Ok(transition)
    }

    /// Clears attention (`finished` AND `needs_input`) when a user focuses a terminal.
    pub fn focus_terminal(
        &self,
        terminal_id: &str,
    ) -> Result<TerminalActivitySnapshot, TerminalServiceError> {
        let transition = self
            .activity
            .focus_terminal(terminal_id)
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        self.emit_activity_transition(terminal_id, &transition);
        Ok(transition.snapshot)
    }

    /// Marks a terminal as read: clears `finished` ONLY and preserves `needs_input`.
    pub fn mark_terminal_read(
        &self,
        terminal_id: &str,
    ) -> Result<TerminalActivitySnapshot, TerminalServiceError> {
        let transition = self
            .activity
            .mark_as_read(terminal_id)
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        self.emit_activity_transition(terminal_id, &transition);
        Ok(transition.snapshot)
    }

    /// Shuts down daemon-side worker connections.
    ///
    /// When `keep_terminals == true`, only disconnects controller IPC so detached workers
    /// and their PTYs survive daemon restart. When `false`, shuts down all connected workers.
    pub fn shutdown(&self, keep_terminals: bool) {
        let workers: Vec<Arc<WorkerConnection>> = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for conn in workers {
            if keep_terminals {
                conn.disconnect();
            } else {
                conn.shutdown_worker_sync("daemon_stop");
            }
        }
        self.workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Returns the last incompatible worker error message recorded during adoption, if any.
    pub fn incompatible_worker_error(&self) -> Option<String> {
        self.incompatible_worker_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the current descriptor for one terminal, if tracked.
    pub fn get_terminal(&self, terminal_id: &str) -> Option<DaemonTerminalInfo> {
        let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
        terms.get(terminal_id).map(|m| self.build_daemon_info(m))
    }

    fn emit_activity_transition(&self, terminal_id: &str, transition: &ActivityTransition) {
        if let Some(reason) = transition.newly_required_attention {
            let reason_str = match reason {
                crate::terminal_activity::TerminalAttentionReason::Finished => "finished",
                crate::terminal_activity::TerminalAttentionReason::NeedsInput => "needs_input",
            };
            let _ = self.events_tx.send(TerminalDaemonEvent::AttentionRequired {
                terminal_id: terminal_id.to_owned(),
                reason: reason_str.to_owned(),
                activity: transition.snapshot.clone(),
            });
        }
        if (transition.state_changed
            || transition.attention_changed
            || transition.exit_code_changed
            || transition.summary_changed)
            && let Some((info, initial_cwd)) = self.get_terminal_with_initial_cwd(terminal_id)
        {
            let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
                terminal_id: terminal_id.to_owned(),
                cwd: info.cwd.clone(),
                previous_cwd: None,
                initial_cwd,
                workspace_id: info.workspace_id.clone(),
                terminal: Box::new(Some(info)),
                removed: false,
            });
        }
    }

    fn worker_for_terminal(
        &self,
        terminal_id: &str,
    ) -> Result<Arc<WorkerConnection>, TerminalServiceError> {
        let rec_id = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(terminal_id)
            .map(|m| m.worker_record_id.clone())
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        self.workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&rec_id)
            .cloned()
            .ok_or_else(|| TerminalServiceError::Worker {
                code: "worker_disconnected".to_owned(),
                message: format!("worker {rec_id} is not connected"),
            })
    }

    fn worker_and_slot(
        &self,
        terminal_id: &str,
    ) -> Result<(Arc<WorkerConnection>, u32), TerminalServiceError> {
        let (rec_id, slot) = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(terminal_id)
            .map(|m| (m.worker_record_id.clone(), m.info.terminal_slot))
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        let conn = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&rec_id)
            .cloned()
            .ok_or_else(|| TerminalServiceError::Worker {
                code: "worker_disconnected".to_owned(),
                message: format!("worker {rec_id} is not connected"),
            })?;
        Ok((conn, slot))
    }

    pub(super) fn update_revision(&self, terminal_id: &str, rev: u64) {
        if let Some(meta) = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(terminal_id)
        {
            meta.info.latest_revision = meta.info.latest_revision.max(rev);
        }
    }

    pub(super) fn mark_exited(&self, terminal_id: &str, exit_code: Option<i32>, rev: u64) {
        let (info, initial_cwd) = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let Some(meta) = terms.get_mut(terminal_id) else {
                return;
            };
            meta.info.alive = false;
            meta.exited_confirmed = true;
            meta.info.exit_code = exit_code;
            meta.info.latest_revision = meta.info.latest_revision.max(rev);
            (self.build_daemon_info(meta), meta.initial_cwd.clone())
        };
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: info.cwd.clone(),
            previous_cwd: None,
            initial_cwd,
            workspace_id: info.workspace_id.clone(),
            terminal: Box::new(Some(info)),
            removed: false,
        });
    }

    pub(super) fn update_title(&self, terminal_id: &str, title: String, rev: u64) {
        let (info, initial_cwd) = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let Some(meta) = terms.get_mut(terminal_id) else {
                return;
            };
            meta.info.title = title;
            meta.info.latest_revision = meta.info.latest_revision.max(rev);
            (self.build_daemon_info(meta), meta.initial_cwd.clone())
        };
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: info.cwd.clone(),
            previous_cwd: None,
            initial_cwd,
            workspace_id: info.workspace_id.clone(),
            terminal: Box::new(Some(info)),
            removed: false,
        });
    }

    pub(super) fn handle_command_event(
        &self,
        terminal_id: &str,
        phase: CommandZonePhase,
        exit_code: Option<i32>,
        rev: u64,
    ) {
        self.update_revision(terminal_id, rev);
        if let Some(transition) = self
            .activity
            .apply_command_event(terminal_id, phase, exit_code)
        {
            self.emit_activity_transition(terminal_id, &transition);
        }
    }

    pub(super) fn handle_program_status(
        &self,
        terminal_id: &str,
        event: ProgramStatusEvent,
        rev: u64,
    ) {
        self.update_revision(terminal_id, rev);
        if let Some(transition) = self.activity.apply_program_status(terminal_id, event) {
            self.emit_activity_transition(terminal_id, &transition);
        }
    }

    pub(super) fn update_cwd(&self, terminal_id: &str, cwd: Option<String>, rev: u64) {
        let (info, previous_cwd, initial_cwd, persisted) = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let Some(meta) = terms.get_mut(terminal_id) else {
                return;
            };
            meta.info.latest_revision = meta.info.latest_revision.max(rev);
            if meta.info.cwd == cwd {
                return;
            }
            let prev = meta.info.cwd.clone();
            meta.info.cwd = cwd;
            let info = self.build_daemon_info(meta);
            let persisted = PersistedTerminalMeta {
                workspace_id: meta.workspace_id.clone(),
                agent_id: meta.agent_id.clone(),
                profile_id: meta.profile_id.clone(),
                cwd: meta.info.cwd.clone(),
                initial_cwd: meta.initial_cwd.clone(),
            };
            (info, prev, meta.initial_cwd.clone(), persisted)
        };
        self.save_persisted_terminal_meta(terminal_id, persisted);
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: info.cwd.clone(),
            previous_cwd,
            initial_cwd,
            workspace_id: info.workspace_id.clone(),
            terminal: Box::new(Some(info)),
            removed: false,
        });
    }

    fn get_terminal_with_initial_cwd(
        &self,
        terminal_id: &str,
    ) -> Option<(DaemonTerminalInfo, Option<String>)> {
        let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
        terms
            .get(terminal_id)
            .map(|m| (self.build_daemon_info(m), m.initial_cwd.clone()))
    }

    fn save_persisted_terminal_meta(&self, terminal_id: &str, meta: PersistedTerminalMeta) {
        let home = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .home
            .clone();
        let mut map = self
            .persisted_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.insert(terminal_id.to_owned(), meta);
        let _ = write_json_atomic(&home.join("terminal-metadata.json"), &*map);
    }

    fn remove_persisted_terminal_meta(&self, terminal_id: &str) {
        let home = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .home
            .clone();
        let mut map = self
            .persisted_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if map.remove(terminal_id).is_some() {
            let _ = write_json_atomic(&home.join("terminal-metadata.json"), &*map);
        }
    }

    fn build_daemon_info(&self, meta: &ManagedTerminalMeta) -> DaemonTerminalInfo {
        let snap = self.activity.snapshot(&meta.info.terminal_id);
        let (
            activity_state,
            requires_attention,
            attention_reason,
            last_exit_code,
            program_app,
            blocked_kind,
            progress,
            status_message,
            status_title,
        ) = match snap {
            Some(s) => (
                match s.state {
                    crate::terminal_activity::TerminalActivityState::Idle => "idle".to_owned(),
                    crate::terminal_activity::TerminalActivityState::Working => {
                        "working".to_owned()
                    }
                },
                s.requires_attention,
                s.attention_reason.map(|r| match r {
                    crate::terminal_activity::TerminalAttentionReason::Finished => {
                        "finished".to_owned()
                    }
                    crate::terminal_activity::TerminalAttentionReason::NeedsInput => {
                        "needs_input".to_owned()
                    }
                }),
                s.last_exit_code,
                s.program_app,
                s.blocked_kind,
                s.progress,
                s.status_message,
                s.status_title,
            ),
            None => (
                "idle".to_owned(),
                false,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ),
        };
        DaemonTerminalInfo {
            terminal_id: meta.info.terminal_id.clone(),
            worker_record_id: meta.worker_record_id.clone(),
            worker_slot: meta.info.terminal_slot,
            title: meta.info.title.clone(),
            pid: meta.info.pid,
            rows: meta.info.rows,
            cols: meta.info.cols,
            cwd: meta.info.cwd.clone(),
            workspace_id: meta.workspace_id.clone(),
            agent_id: meta.agent_id.clone(),
            profile_id: meta.profile_id.clone(),
            created_at: meta.info.created_at.clone(),
            alive: meta.info.alive,
            exit_code: meta.info.exit_code,
            latest_revision: meta.info.latest_revision,
            activity_state,
            requires_attention,
            attention_reason,
            last_exit_code,
            program_app,
            blocked_kind,
            progress,
            status_message,
            status_title,
            size_owner: meta.size_owner,
        }
    }
}

fn load_persisted_terminal_meta(home: &Path) -> BTreeMap<String, PersistedTerminalMeta> {
    read_file_with_retry(&home.join("terminal-metadata.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn resolve_worker_executable(explicit: Option<&Path>) -> PathBuf {
    let env_exe = std::env::var_os("LYREL_TERMINAL_WORKER_EXE")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();
    resolve_worker_executable_with(explicit, env_exe.as_deref(), current_exe.as_deref())
}

fn resolve_worker_executable_with(
    explicit: Option<&Path>,
    env_exe: Option<&Path>,
    current_exe: Option<&Path>,
) -> PathBuf {
    if let Some(p) = explicit
        && p.exists()
    {
        return p.to_path_buf();
    }
    if let Some(p) = env_exe
        && p.exists()
    {
        return p.to_path_buf();
    }
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    if let Some(current) = current_exe {
        let mut search_dirs = Vec::new();
        if let Some(parent) = current.parent() {
            search_dirs.push(parent.to_path_buf());
            if parent.file_name().and_then(|n| n.to_str()) == Some("deps")
                && let Some(grandparent) = parent.parent()
            {
                search_dirs.push(grandparent.to_path_buf());
            }
        }
        for name in [
            format!("lyrel-terminal-worker{exe_suffix}"),
            format!("lyrel-daemon{exe_suffix}"),
            format!("lyrel{exe_suffix}"),
        ] {
            for dir in &search_dirs {
                let candidate = dir.join(&name);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        return current.to_path_buf();
    }
    PathBuf::from(format!("lyrel-terminal-worker{exe_suffix}"))
}

fn resolve_hook_cli() -> Option<String> {
    if let Ok(current) = std::env::current_exe() {
        let name = current
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.starts_with("lyrel-daemon") || name == "lyrel" || name == "lyrel.exe" {
            return Some(current.to_string_lossy().into_owned());
        }
    }
    None
}

fn normalize_verbatim_cwd(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = path.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

fn normalize_cwd_for_match(path: &str) -> String {
    let stripped = normalize_verbatim_cwd(path);
    #[cfg(windows)]
    {
        let mut slash_norm = stripped.replace('/', r"\");
        while slash_norm.len() > 3 && slash_norm.ends_with('\\') {
            slash_norm.pop();
        }
        slash_norm
    }
    #[cfg(not(windows))]
    {
        let mut norm = stripped;
        while norm.len() > 1 && norm.ends_with('/') {
            norm.pop();
        }
        norm
    }
}

fn cwd_matches(actual: &str, normalized_filter: &str) -> bool {
    let normalized_actual = normalize_cwd_for_match(actual);
    #[cfg(windows)]
    {
        normalized_actual.eq_ignore_ascii_case(normalized_filter)
    }
    #[cfg(not(windows))]
    {
        normalized_actual == normalized_filter
    }
}

fn terminal_cwd_matches_or_is_under(actual: &str, target_cwd: &Path) -> bool {
    let norm_actual = normalize_cwd_for_match(actual);
    let canon_actual = std::fs::canonicalize(actual)
        .ok()
        .map(|p| normalize_cwd_for_match(&p.to_string_lossy()));
    let mut target_forms = vec![normalize_cwd_for_match(&target_cwd.to_string_lossy())];
    if let Ok(canon_target) = std::fs::canonicalize(target_cwd) {
        let cf = normalize_cwd_for_match(&canon_target.to_string_lossy());
        if !target_forms.contains(&cf) {
            target_forms.push(cf);
        }
    }

    let sep = if cfg!(windows) { '\\' } else { '/' };
    let actual_forms: Vec<&str> = std::iter::once(norm_actual.as_str())
        .chain(canon_actual.as_deref())
        .collect();

    for a in actual_forms {
        for t in &target_forms {
            let matches_exact = if cfg!(windows) {
                a.eq_ignore_ascii_case(t)
            } else {
                a == t
            };
            if matches_exact {
                return true;
            }
            let prefix = if t.ends_with(sep) {
                t.clone()
            } else {
                format!("{t}{sep}")
            };
            let matches_child = if cfg!(windows) {
                a.len() > prefix.len()
                    && a.get(..prefix.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
            } else {
                a.starts_with(&prefix)
            };
            if matches_child {
                return true;
            }
        }
    }
    false
}

fn slice_lines(text: &str, start: Option<i64>, end: Option<i64>) -> String {
    if start.is_none() && end.is_none() {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let len = lines.len() as i64;
    let norm = |idx: i64| -> usize {
        if idx < 0 {
            (len + idx).max(0) as usize
        } else {
            idx.min(len) as usize
        }
    };
    let s = start.map(norm).unwrap_or(0);
    let e = end.map(norm).unwrap_or(lines.len());
    if s >= e {
        return String::new();
    }
    lines[s..e].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_worker_executable_falls_back_to_lyrel_current_exe() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
        let lyrel_exe = tmp.path().join(format!("lyrel{exe_suffix}"));
        std::fs::write(&lyrel_exe, b"stub").unwrap();

        let resolved = resolve_worker_executable_with(None, None, Some(&lyrel_exe));
        assert_eq!(resolved, lyrel_exe);

        // When dedicated `lyrel-terminal-worker` sits beside `lyrel`, prefer it.
        let worker_exe = tmp
            .path()
            .join(format!("lyrel-terminal-worker{exe_suffix}"));
        std::fs::write(&worker_exe, b"stub").unwrap();
        let resolved2 = resolve_worker_executable_with(None, None, Some(&lyrel_exe));
        assert_eq!(resolved2, worker_exe);

        // Explicit / env override outrank siblings.
        let env_exe = tmp.path().join(format!("custom-worker{exe_suffix}"));
        std::fs::write(&env_exe, b"stub").unwrap();
        let resolved3 = resolve_worker_executable_with(None, Some(&env_exe), Some(&lyrel_exe));
        assert_eq!(resolved3, env_exe);
    }

    #[test]
    fn persisted_terminal_metadata_restores_workspace_id_across_reinit() {
        let tmp = tempfile::tempdir().unwrap();
        let svc1 =
            TerminalService::initialize(TerminalServiceConfig::new(tmp.path().to_path_buf()));
        svc1.save_persisted_terminal_meta(
            "term_keep_1",
            PersistedTerminalMeta {
                workspace_id: Some("ws_alpha".to_owned()),
                agent_id: Some("agent_1".to_owned()),
                profile_id: Some("pwsh".to_owned()),
                cwd: Some("/tmp/ws_alpha/sub".to_owned()),
                initial_cwd: Some("/tmp/ws_alpha".to_owned()),
            },
        );
        drop(svc1);

        let svc2 =
            TerminalService::initialize(TerminalServiceConfig::new(tmp.path().to_path_buf()));
        let loaded = svc2
            .persisted_meta
            .lock()
            .unwrap()
            .get("term_keep_1")
            .cloned()
            .expect("persisted metadata loaded on reinit");
        assert_eq!(loaded.workspace_id.as_deref(), Some("ws_alpha"));
        assert_eq!(loaded.agent_id.as_deref(), Some("agent_1"));
        assert_eq!(loaded.profile_id.as_deref(), Some("pwsh"));

        svc2.remove_persisted_terminal_meta("term_keep_1");
        assert!(
            !svc2
                .persisted_meta
                .lock()
                .unwrap()
                .contains_key("term_keep_1")
        );
    }

    #[test]
    fn cwd_matches_handles_slashes_and_verbatim_prefixes() {
        let filter = normalize_cwd_for_match(r"\\?\C:/Users/Test/Repo/");
        #[cfg(windows)]
        assert!(cwd_matches(r"c:\users\test\repo", &filter));
        #[cfg(not(windows))]
        assert!(cwd_matches(r"\\?\C:/Users/Test/Repo", &filter));
    }

    #[test]
    fn terminal_cwd_matches_or_is_under_handles_subdirectories_and_non_siblings() {
        let base = Path::new(r"C:\Users\Test\worktrees\wt_1");
        #[cfg(windows)]
        {
            assert!(terminal_cwd_matches_or_is_under(
                r"\\?\c:/users/test/worktrees/wt_1/",
                base
            ));
            assert!(terminal_cwd_matches_or_is_under(
                r"c:\users\test\worktrees\wt_1\src\app",
                base
            ));
            assert!(!terminal_cwd_matches_or_is_under(
                r"C:\Users\Test\worktrees\wt_10",
                base
            ));
        }
        #[cfg(not(windows))]
        {
            let unix_base = Path::new("/tmp/worktrees/wt_1");
            assert!(terminal_cwd_matches_or_is_under(
                "/tmp/worktrees/wt_1/",
                unix_base
            ));
            assert!(terminal_cwd_matches_or_is_under(
                "/tmp/worktrees/wt_1/src/app",
                unix_base
            ));
            assert!(!terminal_cwd_matches_or_is_under(
                "/tmp/worktrees/wt_10",
                unix_base
            ));
        }
    }
}
