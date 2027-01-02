//! Server-side plugin process lifecycle: enable/disable/reload/remove, fail-closed
//! required startup, pure-argv build execution, IPC handshake, crash handling, and shutdown.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use lyrel_plugin_sdk::protocol::IpcControlMessage;
use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, PluginManifest, PluginManifestErrorCode, parse_plugin_manifest,
    validate_build_argv, validate_plugin_id,
};
use lyrel_protocol::session::plugins::{PluginLifecycleState, PluginLogLevel, PluginSummary};
use serde_json::json;
use tokio::process::Command;

use crate::access::plugin_service_account;
use crate::atomic_fs::ensure_private_dir;
use crate::managed_processes::GRACEFUL_SHUTDOWN_TIMEOUT;
use crate::paths::{plugin_data_dir, plugins_dir};
use crate::revocation::RevocationEvent;
use crate::schedules::ScheduleService;

use super::process::{
    self, PluginExitStatus, PluginProcessHandle, ProcessCallbacks, SpawnErrorKind,
};
use super::store::InstalledPluginRecord;
use super::{
    PLUGIN_BUILD_TIMEOUT, PluginFatalShutdown, PluginRuntimeError, PluginRuntimeErrorCode,
    PluginRuntimeService,
};

impl PluginRuntimeService {
    /// Enables and starts `plugin_id`. Rejects with [`PluginRuntimeErrorCode::PluginsDisabled`]
    /// when host `pluginsEnabled` is `false`.
    pub async fn enable_plugin(
        self: &Arc<Self>,
        plugin_id: &str,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        if !self.plugins_enabled() {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::PluginsDisabled,
                "third-party server plugins are disabled (set pluginsEnabled: true after reviewing trust notice)",
            ));
        }
        let mut record = self.require_record(plugin_id)?;
        if !record.manifest.is_compatible_with(&self.host_semver) {
            self.set_state(
                plugin_id,
                PluginLifecycleState::Incompatible,
                Some(format!(
                    "requires Lyrel '{}', host is '{}'",
                    record.manifest.lyrel, self.host_semver
                )),
                None,
            );
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::IncompatibleVersion,
                format!(
                    "plugin '{plugin_id}' requires Lyrel '{}', host is '{}'",
                    record.manifest.lyrel, self.host_semver
                ),
            ));
        }

        // If already running, just ensure `enabled: true` is persisted.
        if self.get_running_handle(plugin_id).is_some() {
            record.enabled = true;
            self.save_record(record.clone())?;
            return Ok(self.build_summary(&record));
        }

        // If `server` binary is not yet built on disk and pure argv `build` is declared,
        // run the build step before spawning.
        if let Some(build_argv) = &record.manifest.build
            && process::resolve_contained_plugin_path(
                &record.install_dir,
                &record.manifest.server,
                "server",
            )
            .is_err()
        {
            self.set_state(plugin_id, PluginLifecycleState::Starting, None, None);
            if let Err(err) = self
                .run_build_argv(&record.install_dir, build_argv, plugin_id)
                .await
            {
                self.set_state(
                    plugin_id,
                    PluginLifecycleState::Failed,
                    Some(err.message.clone()),
                    None,
                );
                return Err(err);
            }
        }

        self.set_state(plugin_id, PluginLifecycleState::Starting, None, None);
        match self.spawn_and_handshake(&record).await {
            Ok(handle) => {
                record.enabled = true;
                self.save_record(record.clone())?;
                self.activate_handle(&record.id, handle);
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Info,
                    "plugin enabled and started",
                    None,
                );
                Ok(self.build_summary(&record))
            }
            Err(err) => {
                self.set_state(
                    plugin_id,
                    PluginLifecycleState::Failed,
                    Some(err.message.clone()),
                    None,
                );
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Error,
                    &format!("failed to start plugin: {}", err.message),
                    None,
                );
                Err(err)
            }
        }
    }

    /// Stops `plugin_id` gracefully, revokes its reserved `plugin:<id>` session, and persists
    /// `enabled: false`. Preserves `<LYREL_HOME>/plugin-data/<pluginId>`.
    pub async fn disable_plugin(
        &self,
        plugin_id: &str,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let mut record = self.require_record(plugin_id)?;
        record.enabled = false;
        self.save_record(record.clone())?;

        let old_handle = self.take_active_handle(plugin_id, PluginLifecycleState::Stopping);
        if let Some(handle) = old_handle {
            self.rpc
                .cleanup_plugin_instance(plugin_id, handle.instance_id, "plugin_disabled");
            handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "plugin_disabled",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            self.revoke_plugin_session(plugin_id, Some(handle.instance_id), "plugin_disabled");
            self.notify_stopped(
                plugin_id,
                handle.instance_id,
                &PluginExitStatus {
                    code: Some(0),
                    intentional: true,
                    detail: "plugin disabled".to_owned(),
                },
            );
        } else {
            self.revoke_plugin_session(plugin_id, None, "plugin_disabled");
        }
        self.set_state(plugin_id, PluginLifecycleState::Disabled, None, None);
        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            "plugin disabled",
            None,
        );
        Ok(self.build_summary(&record))
    }

    /// Updates the persisted `required` flag for `plugin_id`.
    pub async fn set_required(
        &self,
        plugin_id: &str,
        required: bool,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let mut record = self.require_record(plugin_id)?;
        record.required = required;
        self.save_record(record.clone())?;
        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            &format!("set required={required}"),
            None,
        );
        Ok(self.build_summary(&record))
    }

    /// Performs atomic `reload`:
    /// 1. Executes declared pure argv `build` with `shell: false` (never shell wrappers).
    /// 2. Re-parses & statically validates `lyrel-plugin.json` and Lyrel SemVer compatibility.
    /// 3. Spawns candidate subprocess and completes handshake.
    /// 4. Atomically swaps active handle, service token, and persisted manifest snapshot.
    /// 5. Gracefully stops the previous instance.
    ///
    /// Any failure in steps 1–3 preserves the old healthy instance untouched.
    pub async fn reload_plugin(
        self: &Arc<Self>,
        plugin_id: &str,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let existing = self.require_record(plugin_id)?;
        self.reload_plugin_from_dir(plugin_id, &existing.install_dir, None)
            .await
    }

    /// Atomically builds, validates, handshakes, and swaps `plugin_id` using files in
    /// `candidate_dir` (never mutating the previous healthy directory on failure, and safe
    /// under Windows executable locks).
    pub(crate) async fn reload_plugin_from_dir(
        self: &Arc<Self>,
        plugin_id: &str,
        candidate_dir: &Path,
        new_source_ref: Option<String>,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        if !self.plugins_enabled() {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::PluginsDisabled,
                "third-party server plugins are disabled",
            ));
        }
        let existing = self.require_record(plugin_id)?;
        let canonical_dir = std::fs::canonicalize(candidate_dir).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!(
                    "cannot resolve candidate plugin directory '{}': {e}",
                    candidate_dir.display()
                ),
            )
        })?;

        // Step 1: Parse current manifest for optional pure argv `build` and execute with shell: false.
        let pre_manifest = self.load_and_validate_manifest(&canonical_dir)?;
        if pre_manifest.id != plugin_id {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!(
                    "manifest id '{}' does not match installed plugin '{plugin_id}'",
                    pre_manifest.id
                ),
            ));
        }
        if let Some(build_argv) = &pre_manifest.build {
            self.run_build_argv(&canonical_dir, build_argv, plugin_id)
                .await?;
        }

        // Step 2: Re-read & validate manifest after build (a build step may update version/bundle).
        let candidate_manifest = self.load_and_validate_manifest(&canonical_dir)?;
        if candidate_manifest.id != plugin_id {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!(
                    "post-build manifest id '{}' does not match installed plugin '{plugin_id}'",
                    candidate_manifest.id
                ),
            ));
        }
        if !candidate_manifest.is_compatible_with(&self.host_semver) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::IncompatibleVersion,
                format!(
                    "plugin '{plugin_id}' requires Lyrel '{}', host is '{}'",
                    candidate_manifest.lyrel, self.host_semver
                ),
            ));
        }

        let mut candidate_record = existing.clone();
        candidate_record.install_dir = canonical_dir;
        if let Some(sr) = new_source_ref {
            candidate_record.source_ref = Some(sr);
        }
        candidate_record.manifest = candidate_manifest;
        candidate_record.enabled = true;

        // Step 3: Spawn candidate instance and complete handshake BEFORE touching active handle.
        let candidate_handle = self.spawn_and_handshake(&candidate_record).await?;

        // Step 4: Atomically swap active handle + service token + persisted manifest snapshot.
        if let Err(err) = self.save_record(candidate_record.clone()) {
            // Roll back candidate cleanly so old healthy instance stays active.
            candidate_handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "reload_save_failed",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            return Err(err);
        }
        let previous_handle = self.swap_active_handle(plugin_id, candidate_handle);

        // Step 5: Gracefully shut down old instance (its stopping flag prevents false crash alerts).
        if let Some(old) = previous_handle {
            self.rpc
                .cleanup_plugin_instance(plugin_id, old.instance_id, "plugin_reloaded");
            old.shutdown_graceful(
                &self.managed_processes,
                "plugin_reloaded",
                GRACEFUL_SHUTDOWN_TIMEOUT,
            )
            .await;
            self.notify_stopped(
                plugin_id,
                old.instance_id,
                &PluginExitStatus {
                    code: Some(0),
                    intentional: true,
                    detail: "replaced by reload".to_owned(),
                },
            );
        }

        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            &format!(
                "plugin reloaded atomically to v{}",
                candidate_record.manifest.version
            ),
            None,
        );
        Ok(self.build_summary(&candidate_record))
    }

    /// Returns IDs of enabled `required: true` plugins that do not currently have a running handle.
    pub fn enabled_required_not_running(&self) -> Vec<String> {
        let required_ids: Vec<String> = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list()
            .into_iter()
            .filter(|r| r.enabled && r.required)
            .map(|r| r.id)
            .collect();
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        required_ids
            .into_iter()
            .filter(|id| rt.get(id).and_then(|e| e.handle.as_ref()).is_none())
            .collect()
    }

    /// Stops, revokes session, and unregisters `plugin_id`.
    ///
    /// Removes the managed plugin code directory when (and only when) it lives strictly inside
    /// `<LYREL_HOME>/plugins/`, never deleting external dev directories installed by reference.
    /// ALWAYS preserves `<LYREL_HOME>/plugin-data/<pluginId>`.
    pub async fn remove_plugin(&self, plugin_id: &str) -> Result<(), PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let existing = self.require_record(plugin_id)?;

        let old_handle = self.take_active_handle(plugin_id, PluginLifecycleState::Stopping);
        if let Some(handle) = old_handle {
            self.rpc
                .cleanup_plugin_instance(plugin_id, handle.instance_id, "plugin_removed");
            handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "plugin_removed",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            self.revoke_plugin_session(plugin_id, Some(handle.instance_id), "plugin_removed");
            self.notify_stopped(
                plugin_id,
                handle.instance_id,
                &PluginExitStatus {
                    code: Some(0),
                    intentional: true,
                    detail: "plugin removed".to_owned(),
                },
            );
        } else {
            self.revoke_plugin_session(plugin_id, None, "plugin_removed");
        }

        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id)
            .map_err(|e| {
                PluginRuntimeError::new(PluginRuntimeErrorCode::StorageError, e.to_string())
            })?;
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id);
        self.notifications.clear_plugin(plugin_id);

        // Delete managed plugin code directory ONLY if strictly inside `<LYREL_HOME>/plugins/`.
        // Never remove external dev directories installed by reference or `plugins/` itself.
        let managed_root = plugins_dir(&self.lyrel_home);
        let data_dir = plugin_data_dir(&self.lyrel_home, plugin_id);
        let mut removed_managed_dir = false;
        if let (Ok(canon_root), Ok(canon_install)) = (
            std::fs::canonicalize(&managed_root),
            std::fs::canonicalize(&existing.install_dir),
        ) {
            let inside_managed_root =
                canon_install.starts_with(&canon_root) && canon_install != canon_root;
            let touches_data_dir = std::fs::canonicalize(&data_dir)
                .map(|canon_data| {
                    canon_install == canon_data || canon_install.starts_with(&canon_data)
                })
                .unwrap_or(false);
            if inside_managed_root && !touches_data_dir {
                match std::fs::remove_dir_all(&canon_install) {
                    Ok(()) => {
                        removed_managed_dir = true;
                    }
                    Err(err) => {
                        self.logs.append_entry(
                            &self.lyrel_home,
                            plugin_id,
                            PluginLogLevel::Warn,
                            &format!(
                                "failed to remove managed plugin directory '{}': {err}",
                                canon_install.display()
                            ),
                            None,
                        );
                    }
                }
            }
        }

        // Intentionally DO NOT delete `<LYREL_HOME>/plugin-data/<pluginId>`.
        process::remove_plugin_run_dir(&self.lyrel_home, plugin_id);
        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            if removed_managed_dir {
                "plugin removed (managed code dir deleted, plugin-data preserved)"
            } else {
                "plugin removed (plugin-data preserved)"
            },
            None,
        );
        Ok(())
    }

    /// Starts all enabled `required: true` plugins before releasing `PluginsReadyGate` and
    /// accepting client traffic. Triggers fail-closed fatal shutdown on any failure.
    pub async fn start_enabled_required_plugins(
        self: &Arc<Self>,
    ) -> Result<(), PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let required: Vec<InstalledPluginRecord> = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list()
            .into_iter()
            .filter(|r| r.enabled && r.required)
            .collect();

        if required.is_empty() {
            return Ok(());
        }

        if !self.plugins_enabled() {
            let ids: Vec<String> = required.iter().map(|r| r.id.clone()).collect();
            let err = PluginRuntimeError::new(
                PluginRuntimeErrorCode::PluginsDisabled,
                format!(
                    "required plugins [{}] are enabled, but pluginsEnabled is false",
                    ids.join(", ")
                ),
            );
            self.trigger_fatal_shutdown(&ids[0], err.message.clone());
            return Err(err);
        }

        for record in required {
            if self.get_running_handle(&record.id).is_some() {
                continue;
            }
            self.set_state(&record.id, PluginLifecycleState::Starting, None, None);
            match self.spawn_and_handshake(&record).await {
                Ok(handle) => {
                    self.activate_handle(&record.id, handle);
                    self.logs.append_entry(
                        &self.lyrel_home,
                        &record.id,
                        PluginLogLevel::Info,
                        "required plugin started before PluginsReadyGate release",
                        None,
                    );
                }
                Err(err) => {
                    let reason = format!(
                        "required plugin '{}' failed to start: {}",
                        record.id, err.message
                    );
                    self.set_state(
                        &record.id,
                        PluginLifecycleState::Failed,
                        Some(reason.clone()),
                        None,
                    );
                    self.logs.append_entry(
                        &self.lyrel_home,
                        &record.id,
                        PluginLogLevel::Error,
                        &reason,
                        None,
                    );
                    self.trigger_fatal_shutdown(&record.id, reason.clone());
                    return Err(PluginRuntimeError::new(err.code, reason));
                }
            }
        }
        Ok(())
    }

    /// Starts all enabled non-required plugins; failures remain strictly isolated per plugin.
    pub async fn start_enabled_optional_plugins(self: &Arc<Self>) {
        if !self.plugins_enabled() {
            return;
        }
        let optional: Vec<InstalledPluginRecord> = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list()
            .into_iter()
            .filter(|r| r.enabled && !r.required)
            .collect();

        for record in optional {
            let _guard = self.lifecycle_lock.lock().await;
            if self.get_running_handle(&record.id).is_some() {
                continue;
            }
            self.set_state(&record.id, PluginLifecycleState::Starting, None, None);
            match self.spawn_and_handshake(&record).await {
                Ok(handle) => {
                    self.activate_handle(&record.id, handle);
                }
                Err(err) => {
                    self.set_state(
                        &record.id,
                        PluginLifecycleState::Failed,
                        Some(err.message.clone()),
                        None,
                    );
                    self.logs.append_entry(
                        &self.lyrel_home,
                        &record.id,
                        PluginLogLevel::Error,
                        &format!(
                            "optional plugin failed to start (daemon stays healthy): {}",
                            err.message
                        ),
                        None,
                    );
                }
            }
        }
    }

    /// Runs fail-closed required plugin startup, releases `Schedules::PluginsReadyGate` ONLY
    /// after all required plugins finish handshake (respecting externally deferred gates), and
    /// then starts optional enabled plugins.
    pub async fn startup_plugins_and_release_gate(
        self: &Arc<Self>,
        schedules: &ScheduleService,
    ) -> Result<(), PluginRuntimeError> {
        self.start_enabled_required_plugins().await?;
        schedules.release_plugins_ready_if_not_deferred();
        self.start_enabled_optional_plugins().await;
        Ok(())
    }

    /// Gracefully shuts down every running plugin subprocess and revokes its service session.
    pub async fn shutdown_all(&self) {
        let handles: Vec<(String, Arc<PluginProcessHandle>)> = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (id, entry) in rt.iter_mut() {
                if let Some(h) = entry.handle.take() {
                    entry.state = PluginLifecycleState::Stopping;
                    out.push((id.clone(), h));
                }
            }
            out
        };
        for (plugin_id, handle) in handles {
            self.rpc
                .cleanup_plugin_instance(&plugin_id, handle.instance_id, "daemon_shutdown");
            handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "daemon_shutdown",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            self.revoke_plugin_session(&plugin_id, Some(handle.instance_id), "daemon_shutdown");
            self.set_state(&plugin_id, PluginLifecycleState::Disabled, None, None);
        }
    }

    pub(super) fn load_and_validate_manifest(
        &self,
        install_dir: &Path,
    ) -> Result<PluginManifest, PluginRuntimeError> {
        let manifest_path = install_dir.join(PLUGIN_MANIFEST_FILENAME);
        let raw = std::fs::read_to_string(&manifest_path).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!("failed to read '{}': {e}", manifest_path.display()),
            )
        })?;
        let manifest = parse_plugin_manifest(&raw).map_err(|e| {
            let code = match e.code {
                PluginManifestErrorCode::ProtectedBuiltinId => {
                    PluginRuntimeErrorCode::ProtectedBuiltinId
                }
                _ => PluginRuntimeErrorCode::InvalidManifest,
            };
            PluginRuntimeError::new(code, e.to_string())
        })?;
        validate_plugin_id(&manifest.id).map_err(|e| {
            let code = match e.code {
                PluginManifestErrorCode::ProtectedBuiltinId => {
                    PluginRuntimeErrorCode::ProtectedBuiltinId
                }
                _ => PluginRuntimeErrorCode::InvalidManifest,
            };
            PluginRuntimeError::new(code, e.to_string())
        })?;
        Ok(manifest)
    }

    async fn run_build_argv(
        &self,
        install_dir: &Path,
        argv: &[String],
        plugin_id: &str,
    ) -> Result<(), PluginRuntimeError> {
        validate_build_argv(argv).map_err(|e| {
            PluginRuntimeError::new(PluginRuntimeErrorCode::BuildFailed, e.to_string())
        })?;
        let program_owned: String = {
            let raw_program = &argv[0];
            #[cfg(windows)]
            {
                if (raw_program.contains('/') || raw_program.contains('\\'))
                    && !raw_program.to_ascii_lowercase().ends_with(".exe")
                    && process::resolve_contained_plugin_path(install_dir, raw_program, "build[0]")
                        .is_err()
                    && let Ok(resolved_exe) = process::resolve_contained_plugin_path(
                        install_dir,
                        &format!("{raw_program}.exe"),
                        "build[0]",
                    )
                {
                    resolved_exe.to_string_lossy().into_owned()
                } else {
                    raw_program.clone()
                }
            }
            #[cfg(not(windows))]
            {
                raw_program.clone()
            }
        };
        let args = &argv[1..];
        let std_cmd = self.managed_processes.build_command(&program_owned, args);
        let mut cmd = Command::from(std_cmd);
        cmd.current_dir(install_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

        let output = tokio::time::timeout(PLUGIN_BUILD_TIMEOUT, cmd.output())
            .await
            .map_err(|_| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::BuildFailed,
                    format!(
                        "plugin '{plugin_id}' build timed out after {}s",
                        PLUGIN_BUILD_TIMEOUT.as_secs()
                    ),
                )
            })?
            .map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::BuildFailed,
                    format!("failed to execute plugin '{plugin_id}' build command: {e}"),
                )
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let msg = format!(
                "plugin '{plugin_id}' build exited with {:?}: {}",
                output.status.code(),
                stderr.trim()
            );
            self.logs.append_entry(
                &self.lyrel_home,
                plugin_id,
                PluginLogLevel::Error,
                &msg,
                None,
            );
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::BuildFailed,
                msg,
            ));
        }
        Ok(())
    }

    async fn spawn_and_handshake(
        self: &Arc<Self>,
        record: &InstalledPluginRecord,
    ) -> Result<Arc<PluginProcessHandle>, PluginRuntimeError> {
        let data_dir = self.data_dir_for(&record.id);
        ensure_private_dir(&data_dir).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::StorageError,
                format!(
                    "failed to ensure plugin data dir '{}': {e}",
                    data_dir.display()
                ),
            )
        })?;

        let weak_self = Arc::downgrade(self);
        let callbacks = ProcessCallbacks {
            on_control: Arc::new({
                let weak = weak_self.clone();
                move |plugin_id, instance_id, msg| {
                    if let Some(svc) = weak.upgrade() {
                        if svc
                            .hooks
                            .handle_control_message(plugin_id, instance_id, &msg)
                        {
                            return;
                        }
                        svc.handle_plugin_control(plugin_id, instance_id, msg);
                    }
                }
            }),
            on_binary: Arc::new({
                let weak = weak_self.clone();
                move |plugin_id, instance_id, frame| {
                    if let Some(svc) = weak.upgrade() {
                        let sink = svc
                            .event_sink
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        if let Some(s) = sink {
                            svc.rpc
                                .handle_plugin_binary(plugin_id, instance_id, frame.clone());
                            s.on_binary_frame(plugin_id, instance_id, frame);
                        } else {
                            svc.rpc.handle_plugin_binary(plugin_id, instance_id, frame);
                        }
                    }
                }
            }),
            on_exit: Arc::new(move |plugin_id, instance_id, status| {
                if let Some(svc) = weak_self.upgrade() {
                    svc.handle_process_exit(&plugin_id, instance_id, status);
                }
            }),
        };

        let settings = self
            .settings
            .register_schema(&record.id, record.manifest.settings_schema.clone());

        process::spawn_plugin_process(process::SpawnPluginRequest {
            lyrel_home: &self.lyrel_home,
            install_dir: &record.install_dir,
            manifest: &record.manifest,
            host_info: &self.host_info,
            data_dir: &data_dir,
            settings,
            ledger: Arc::clone(&self.managed_processes),
            logs: Arc::clone(&self.logs),
            callbacks,
        })
        .await
        .map_err(|err| {
            let code = match err.kind {
                SpawnErrorKind::InvalidPath => PluginRuntimeErrorCode::InvalidPath,
                SpawnErrorKind::SpawnFailed => PluginRuntimeErrorCode::SpawnFailed,
                SpawnErrorKind::HandshakeFailed => PluginRuntimeErrorCode::HandshakeFailed,
            };
            PluginRuntimeError::new(code, err.message)
        })
    }

    fn activate_handle(&self, plugin_id: &str, handle: Arc<PluginProcessHandle>) {
        let principal = plugin_service_account(plugin_id);
        {
            let mut tokens = self
                .service_tokens
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tokens.insert(
                principal,
                (handle.instance_id, handle.service_token.clone()),
            );
        }
        self.set_state(
            plugin_id,
            PluginLifecycleState::Running,
            None,
            Some(Arc::clone(&handle)),
        );
        self.providers
            .handle_plugin_started(plugin_id, Arc::clone(&handle));
        self.worktree_managers
            .handle_plugin_started(plugin_id, Arc::clone(&handle));
        self.tunnel_providers
            .handle_plugin_started(plugin_id, Arc::clone(&handle));
        self.auth_sources
            .on_plugin_started(plugin_id, Arc::clone(&handle));
        self.access_authenticators
            .on_plugin_started(plugin_id, Arc::clone(&handle));
        self.usage_sources
            .on_plugin_started(plugin_id, Arc::clone(&handle));
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_plugin_started(plugin_id, handle);
        }
    }

    fn swap_active_handle(
        &self,
        plugin_id: &str,
        new_handle: Arc<PluginProcessHandle>,
    ) -> Option<Arc<PluginProcessHandle>> {
        let principal = plugin_service_account(plugin_id);
        {
            let mut tokens = self
                .service_tokens
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tokens.insert(
                principal,
                (new_handle.instance_id, new_handle.service_token.clone()),
            );
        }
        let previous = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            let entry = rt.entry(plugin_id.to_owned()).or_default();
            entry.state = PluginLifecycleState::Running;
            entry.last_error = None;
            entry.handle.replace(Arc::clone(&new_handle))
        };
        self.providers
            .handle_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.worktree_managers
            .handle_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.tunnel_providers
            .handle_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.auth_sources
            .on_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.access_authenticators
            .on_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.usage_sources
            .on_plugin_started(plugin_id, Arc::clone(&new_handle));
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_plugin_started(plugin_id, new_handle);
        }
        previous
    }

    fn take_active_handle(
        &self,
        plugin_id: &str,
        next_state: PluginLifecycleState,
    ) -> Option<Arc<PluginProcessHandle>> {
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let entry = rt.entry(plugin_id.to_owned()).or_default();
        entry.state = next_state;
        entry.handle.take()
    }

    fn handle_process_exit(&self, plugin_id: &str, instance_id: u64, status: PluginExitStatus) {
        let is_active_instance = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = rt.get_mut(plugin_id)
                && entry
                    .handle
                    .as_ref()
                    .is_some_and(|h| h.instance_id == instance_id)
            {
                entry.handle = None;
                if !status.intentional {
                    entry.state = PluginLifecycleState::Failed;
                    entry.last_error = Some(status.detail.clone());
                }
                true
            } else {
                false
            }
        };

        // Ignore exits belonging to an old instance already swapped out during `reload`.
        if !is_active_instance {
            return;
        }

        self.rpc
            .cleanup_plugin_instance(plugin_id, instance_id, &status.detail);
        self.revoke_plugin_session(plugin_id, Some(instance_id), &status.detail);
        self.notify_stopped(plugin_id, instance_id, &status);

        if status.intentional {
            return;
        }

        let is_required = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .is_some_and(|r| r.required && r.enabled);

        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Error,
            &status.detail,
            Some(json!({
                "required": is_required,
                "exitCode": status.code,
            })),
        );

        if is_required {
            let reason = format!(
                "required plugin '{}' exited unexpectedly: {}",
                plugin_id, status.detail
            );
            self.trigger_fatal_shutdown(plugin_id, reason);
        }
    }

    fn revoke_plugin_session(&self, plugin_id: &str, instance_id: Option<u64>, reason: &str) {
        let principal = plugin_service_account(plugin_id);
        {
            let mut tokens = self
                .service_tokens
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let should_remove = match (tokens.get(&principal), instance_id) {
                (Some((active_id, _)), Some(expected)) => *active_id == expected,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if should_remove {
                tokens.remove(&principal);
            }
        }
        self.active_sessions.evict_by_account(&principal);
        self.revocation.publish(RevocationEvent::PrincipalRevoked {
            principal_id: principal,
            reason: reason.to_owned(),
        });
    }

    fn trigger_fatal_shutdown(&self, plugin_id: &str, reason: String) {
        let _ = self.fatal_tx.send(Some(PluginFatalShutdown {
            plugin_id: plugin_id.to_owned(),
            reason,
        }));
        self.daemon_shutdown.cancel();
    }

    fn handle_plugin_control(&self, plugin_id: &str, instance_id: u64, msg: IpcControlMessage) {
        if self
            .providers
            .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .worktree_managers
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .tunnel_providers
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .auth_sources
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .access_authenticators
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .usage_sources
                .handle_control_message(plugin_id, instance_id, &msg)
            || self.rpc.handle_plugin_control(plugin_id, instance_id, &msg)
        {
            return;
        }
        if let IpcControlMessage::Notify { notification } = msg {
            let allowed = self
                .runtime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(plugin_id)
                .and_then(|e| e.handle.as_ref())
                .is_some_and(|h| h.instance_id == instance_id && h.registration.notifications);
            if !allowed {
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Warn,
                    "dropped plugin notification: capability not declared",
                    Some(json!({ "code": "notifications_disabled" })),
                );
                return;
            }
            if let Err(err) = self.notifications.dispatch(plugin_id, notification) {
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Warn,
                    &format!("dropped plugin notification ({})", err.code()),
                    Some(json!({ "code": err.code() })),
                );
            }
            return;
        }
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_control_message(plugin_id, instance_id, msg);
        }
    }

    fn notify_stopped(&self, plugin_id: &str, instance_id: u64, status: &PluginExitStatus) {
        self.providers
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.worktree_managers
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.tunnel_providers
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.hooks
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.auth_sources.on_plugin_stopped(plugin_id, instance_id);
        self.access_authenticators
            .on_plugin_stopped(plugin_id, instance_id);
        self.usage_sources.on_plugin_stopped(plugin_id, instance_id);
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_plugin_stopped(plugin_id, instance_id, status);
        }
    }
}
