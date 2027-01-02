//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use super::{HostApi, host_id_from};
use crate::diff_assembler::{DirSubKey, MuxAcquireOutcome, MuxReleaseOutcome};
use crate::dto::fs_transfer::*;
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::runtime::engine_dispatch::{
    ENGINE_TERMINAL_LISTENERS, current_thread_mailbox_id, maybe_prune_thread_mailbox,
    merge_payload_preserving_reserved,
};
use crate::runtime::host_registry::core;
use crate::runtime::send_host_rpc;
use crate::terminal_bridge::{
    CreateTerminalInputDto, TerminalActivityDto, TerminalCommandOutputDto, TerminalInfoDto,
    TerminalProfileDto, TerminalResizeIntentKind, TerminalStreamEventDto,
    TerminalSubscribeResultDto, parse_capture_output, parse_terminal_activity,
    parse_terminal_command_output, parse_terminal_list, parse_terminal_profiles,
    parse_terminal_single, parse_terminal_subscribe_result,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::client_runtime;

impl HostApi {
    /// Lists active **Terminals** on this host, optionally filtered by `cwd` or `workspace_id`.
    pub(super) async fn list_terminals_impl(
        this: Instance<Self>,
        cwd: Option<String>,
        workspace_id: Option<String>,
    ) -> Result<Vec<TerminalInfoDto>, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "list_terminals_request" });
        if let Some(c) = cwd {
            msg["cwd"] = Value::String(c);
        }
        if let Some(ws) = workspace_id {
            msg["workspaceId"] = Value::String(ws);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        Ok(parse_terminal_list(&resp))
    }

    /// Creates a new managed **Terminal** on the host (supporting **Terminal profile** selection).
    pub(super) async fn create_terminal_impl(
        this: Instance<Self>,
        input: CreateTerminalInputDto,
    ) -> Result<TerminalInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let rows = input.rows.unwrap_or(24).max(1);
        let cols = input.cols.unwrap_or(80).max(1);
        let mut msg = json!({
            "type": "create_terminal_request",
            "cwd": input.cwd,
            "size": { "rows": rows, "cols": cols },
        });
        if let Some(ws) = input.workspace_id {
            msg["workspaceId"] = Value::String(ws);
        }
        if let Some(name) = input.name {
            msg["name"] = Value::String(name);
        }
        if let Some(agent_id) = input.agent_id {
            msg["agentId"] = Value::String(agent_id);
        }
        if let Some(cmd) = input.command {
            msg["command"] = Value::String(cmd);
        }
        if let Some(args) = input.args {
            msg["args"] = json!(args);
        }
        if let Some(profile_id) = input.profile_id {
            msg["profileId"] = Value::String(profile_id);
        }
        let resp = send_host_rpc(&host_id, msg, false, 20_000).await?;
        Ok(parse_terminal_single(&resp))
    }

    /// Renames a managed **Terminal** (`terminal.rename.request`).
    pub(super) async fn rename_terminal_impl(
        this: Instance<Self>,
        terminal_id: String,
        title: String,
    ) -> Result<TerminalInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "terminal.rename.request",
                "terminalId": terminal_id,
                "title": title,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_single(&resp))
    }

    /// Subscribes this connection to a **Terminal**'s multiplexed binary stream (`0x01`–`0x08`).
    /// Register `onTerminalEvent(terminalId, ...)` first so replay frames are never missed.
    pub(super) async fn subscribe_terminal_impl(
        this: Instance<Self>,
        terminal_id: String,
        max_history_lines: Option<u32>,
    ) -> Result<TerminalSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "subscribe_terminal_request",
            "terminalId": terminal_id,
        });
        if let Some(max_lines) = max_history_lines {
            msg["restore"] = json!({ "maxHistoryLines": max_lines });
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        Ok(parse_terminal_subscribe_result(&resp))
    }

    /// Unsubscribes from a **Terminal** binary stream slot and releases client-side replay state.
    pub(super) async fn unsubscribe_terminal_impl(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, terminal_id);
            Err(feature_unavailable_error(
                "HostApi.unsubscribeTerminal",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            conn.unregister_terminal_slot(&terminal_id);
            let msg = json!({
                "type": "unsubscribe_terminal_request",
                "terminalId": terminal_id,
            });
            conn.send_session_notification(msg)
        }
    }

    /// Registers a single-writer stream listener for `terminal_id` (or `"*"` for all terminals
    /// on this host). Returns a `Stop` cleanup handle.
    ///
    /// Note: callers outside `AppShell` must ensure the `HostRuntime` pump is running first
    /// (e.g. `await HostRuntime.hosts()` or `await HostRuntime.onEvent(...)`), because NSH
    /// `#[class]` calls do not bind a reactive runtime for `spawn()`.
    pub(super) fn on_terminal_event_impl(
        &self,
        terminal_id: String,
        listener: Callback<TerminalStreamEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_TERMINAL_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(id, (host_id, terminal_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_TERMINAL_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Sends raw keyboard/paste bytes over binary `Input (0x02)` frame on the subscribed slot.
    pub(super) async fn send_terminal_input_impl(
        this: Instance<Self>,
        terminal_id: String,
        data: String,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, terminal_id, data);
            Err(feature_unavailable_error(
                "HostApi.sendTerminalInput",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            conn.send_terminal_input(&terminal_id, data.as_bytes())
        }
    }

    /// Sends a binary `Resize (0x03)` frame with explicit `intent: "claim" | "update"`.
    pub(super) async fn resize_terminal_impl(
        this: Instance<Self>,
        terminal_id: String,
        rows: u32,
        cols: u32,
        intent: TerminalResizeIntentKind,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, terminal_id, rows, cols, intent);
            Err(feature_unavailable_error(
                "HostApi.resizeTerminal",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            conn.send_terminal_resize(&terminal_id, rows, cols, intent.to_protocol())
        }
    }

    /// Synchronizes the semantic terminal color palette (`TerminalClientMessage::Palette`)
    /// to the daemon -> detached **Terminal worker**.
    pub(super) async fn send_terminal_palette_impl(
        this: Instance<Self>,
        terminal_id: String,
        default_colors: Value,
        intent: Option<String>,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, terminal_id, default_colors, intent);
            Err(feature_unavailable_error(
                "HostApi.sendTerminalPalette",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            let mut message = json!({
                "type": "palette",
                "defaultColors": default_colors,
            });
            if let Some(intent_val) = intent {
                message["intent"] = Value::String(intent_val);
            }
            let msg = json!({
                "type": "terminal_input",
                "terminalId": terminal_id,
                "message": message,
            });
            conn.send_session_notification(msg)
        }
    }

    /// Kills a managed **Terminal** (`kill_terminal_request`).
    pub(super) async fn kill_terminal_impl(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "kill_terminal_request",
                "terminalId": terminal_id,
            }),
            false,
            10_000,
        )
        .await?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Ok(conn) = core().get_conn(&host_id) {
            conn.unregister_terminal_slot(&terminal_id);
        }
        Ok(parse_terminal_single(&resp))
    }

    /// Captures rendered terminal text/scrollback (`capture_terminal_request`).
    pub(super) async fn capture_terminal_impl(
        this: Instance<Self>,
        terminal_id: String,
        start: Option<i64>,
        end: Option<i64>,
        strip_ansi: Option<bool>,
    ) -> Result<String, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "capture_terminal_request",
            "terminalId": terminal_id,
            "stripAnsi": strip_ansi.unwrap_or(true),
        });
        if let Some(s) = start {
            msg["start"] = json!(s);
        }
        if let Some(e) = end {
            msg["end"] = json!(e);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        Ok(parse_capture_output(&resp))
    }

    /// Retrieves the clean output and status of the most recent OSC 133 **Command zone**
    /// (`lyrel.terminal.command_output.request`).
    pub(super) async fn get_terminal_command_output_impl(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalCommandOutputDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.terminal.command_output.request",
                "terminalId": terminal_id,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_command_output(&resp))
    }

    /// Lists available **Terminal profiles** (`lyrel.terminal_profile.list.request`).
    pub(super) async fn list_terminal_profiles_impl(
        this: Instance<Self>,
    ) -> Result<Vec<TerminalProfileDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.terminal_profile.list.request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_profiles(&resp))
    }

    /// Creates or updates a **Terminal profile** (`lyrel.terminal_profile.upsert.request`).
    pub(super) async fn upsert_terminal_profile_impl(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "lyrel.terminal_profile.upsert.request" });
        merge_payload_preserving_reserved(&mut msg, payload, &["type"]);
        send_host_rpc(&host_id, msg, true, 10_000).await
    }

    /// Deletes a custom **Terminal profile** (`lyrel.terminal_profile.delete.request`).
    pub(super) async fn delete_terminal_profile_impl(
        this: Instance<Self>,
        profile_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.terminal_profile.delete.request",
                "profileId": profile_id,
            }),
            true,
            10_000,
        )
        .await
    }

    /// Updates the host's persisted **Terminal profile** defaults (`lyrel.terminal_profile.config.set.request`).
    pub(super) async fn set_terminal_profile_config_impl(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "lyrel.terminal_profile.config.set.request" });
        merge_payload_preserving_reserved(&mut msg, payload, &["type"]);
        send_host_rpc(&host_id, msg, true, 10_000).await
    }

    /// Reads the host's persisted daemon config JSON (`get_daemon_config_request`).
    pub(super) async fn get_daemon_config_impl(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "get_daemon_config_request" }),
            false,
            10_000,
        )
        .await
    }

    /// Patches the host's persisted daemon config JSON (`set_daemon_config_request`).
    pub(super) async fn set_daemon_config_impl(
        this: Instance<Self>,
        config: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "set_daemon_config_request",
                "config": config,
            }),
            false,
            10_000,
        )
        .await
    }

    /// Marks a **Terminal** focused, clearing any `finished` or `needs_input` attention state.
    pub(super) async fn focus_terminal_impl(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalActivityDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.terminal.focus.request",
                "terminalId": terminal_id,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_activity(&resp))
    }

    /// Lists entries inside a directory via `file_explorer_request` (`mode: "list"`).
    pub(super) async fn file_explorer_list_impl(
        this: Instance<Self>,
        cwd: String,
        path: Option<String>,
    ) -> Result<FsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "file_explorer_request",
            "cwd": cwd,
            "mode": "list",
        });
        if let Some(p) = path {
            msg["path"] = Value::String(p);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        Ok(parse_fs_list(&resp))
    }

    /// Reads file contents & metadata via `file_explorer_request` (`mode: "file"`).
    pub(super) async fn file_explorer_read_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
        accept_binary: Option<bool>,
        max_bytes: Option<u64>,
        if_revision: Option<String>,
    ) -> Result<FsFileReadResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "file_explorer_request",
            "cwd": cwd,
            "path": path,
            "mode": "file",
        });
        if let Some(ab) = accept_binary {
            msg["acceptBinary"] = Value::Bool(ab);
        }
        if let Some(mb) = max_bytes {
            msg["maxBytes"] = json!(mb);
        }
        if let Some(rev) = if_revision {
            msg["ifRevision"] = Value::String(rev);
        }
        let resp = send_host_rpc(&host_id, msg, true, 20_000).await?;
        Ok(parse_fs_file_read(&resp))
    }

    /// Writes a file atomically with optimistic concurrency locking (`fs.file.write.request`).
    pub(super) async fn fs_file_write_impl(
        this: Instance<Self>,
        input: FsFileWriteInputDto,
    ) -> Result<FsFileWriteResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "fs.file.write.request",
            "cwd": input.cwd,
            "path": input.path,
            "content": input.content,
            "expectedModifiedAt": input.expected_modified_at,
        });
        if let Some(enc) = input.content_encoding {
            msg["contentEncoding"] = Value::String(enc);
        }
        if let Some(rev) = input.expected_revision {
            msg["expectedRevision"] = Value::String(rev);
        }
        let resp = send_host_rpc(&host_id, msg, false, 20_000).await?;
        Ok(parse_fs_file_write(&resp))
    }

    /// Subscribes to live disk updates for `path` inside `(serverId, cwd)`, multiplexing sibling
    /// workspaces sharing the same `(serverId, cwd, path)` onto one daemon subscription.
    pub(super) async fn fs_file_subscribe_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
        consumer_id: Option<String>,
    ) -> Result<FsFileSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let server_id = core().server_id_for_host(&host_id);
        let norm_path = path.trim().replace('\\', "/");
        let consumer = consumer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_owned();
        let key = DirSubKey::new(&host_id, &server_id, &cwd, &format!("fs:{norm_path}"));

        let acquire = core()
            .fs_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire(key.clone(), &consumer);
        if let MuxAcquireOutcome::Reuse {
            subscription_id: Some(sub_id),
            ..
        } = acquire
        {
            return Ok(FsFileSubscribeResultDto {
                subscription_id: sub_id,
                path: norm_path,
                revision: None,
                modified_at: None,
                reused: true,
            });
        }

        let res = send_host_rpc(
            &host_id,
            json!({
                "type": "fs.file.subscribe.request",
                "cwd": cwd,
                "path": norm_path,
            }),
            true,
            15_000,
        )
        .await;
        match res {
            Ok(resp) => {
                let dto = parse_fs_file_subscribe(&resp, false);
                core()
                    .fs_mux
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .bind_server_subscription(&key, dto.subscription_id.clone(), None);
                Ok(dto)
            }
            Err(err) => {
                core()
                    .fs_mux
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .release(&key, &consumer);
                Err(err)
            }
        }
    }

    /// Releases one consumer reference on a multiplexed `(serverId, cwd, path)` file subscription.
    /// Sends `fs.file.unsubscribe.request` only when the last consumer detaches.
    pub(super) async fn fs_file_unsubscribe_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
        consumer_id: Option<String>,
        subscription_id: Option<String>,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let server_id = core().server_id_for_host(&host_id);
        let norm_path = path.trim().replace('\\', "/");
        let consumer = consumer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        let key = DirSubKey::new(&host_id, &server_id, &cwd, &format!("fs:{norm_path}"));

        let release = {
            let mut mux = core().fs_mux.lock().unwrap_or_else(|e| e.into_inner());
            let r = mux.release(&key, consumer);
            if r == MuxReleaseOutcome::NotFound
                && let Some(ref sid) = subscription_id
            {
                mux.release_by_subscription_id(&host_id, sid, Some(consumer))
            } else {
                r
            }
        };

        match release {
            MuxReleaseOutcome::StillActive { .. } => Ok(false),
            MuxReleaseOutcome::NeedUnsubscribe {
                subscription_id: sub_id,
                ..
            } => {
                if let Some(id) = sub_id.or(subscription_id) {
                    let _ = send_host_rpc(
                        &host_id,
                        json!({
                            "type": "fs.file.unsubscribe.request",
                            "subscriptionId": id,
                        }),
                        true,
                        10_000,
                    )
                    .await?;
                }
                Ok(true)
            }
            MuxReleaseOutcome::NotFound => {
                if let Some(id) = subscription_id {
                    let _ = send_host_rpc(
                        &host_id,
                        json!({
                            "type": "fs.file.unsubscribe.request",
                            "subscriptionId": id,
                        }),
                        true,
                        10_000,
                    )
                    .await?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
        }
    }

    /// Creates a new file or directory via `fs.entry.create.request`.
    pub(super) async fn fs_entry_create_impl(
        this: Instance<Self>,
        cwd: String,
        parent_path: String,
        name: String,
        kind: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.create.request",
                "cwd": cwd,
                "parentPath": parent_path,
                "name": name,
                "kind": kind,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Renames a file or directory via `fs.entry.rename.request`.
    pub(super) async fn fs_entry_rename_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
        name: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.rename.request",
                "cwd": cwd,
                "path": path,
                "name": name,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Duplicates a file or directory via `fs.entry.duplicate.request`.
    pub(super) async fn fs_entry_duplicate_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.duplicate.request",
                "cwd": cwd,
                "path": path,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Deletes a file or directory via `fs.entry.delete.request`.
    pub(super) async fn fs_entry_delete_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.delete.request",
                "cwd": cwd,
                "path": path,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Subscribes to live directory-tree change notifications via `lyrel.fs.directory.subscribe.request`.
    pub(super) async fn subscribe_directory_watch_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
        subscription_id: Option<String>,
    ) -> Result<DirectorySubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "lyrel.fs.directory.subscribe.request",
            "cwd": cwd,
            "path": path,
        });
        if let Some(sub_id) = subscription_id.filter(|s| !s.trim().is_empty()) {
            msg["subscriptionId"] = Value::String(sub_id);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        Ok(parse_directory_subscribe_result(&resp))
    }

    /// Unsubscribes from live directory-tree change notifications via `lyrel.fs.directory.unsubscribe.request`.
    pub(super) async fn unsubscribe_directory_watch_impl(
        this: Instance<Self>,
        subscription_id: String,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let _ = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.fs.directory.unsubscribe.request",
                "subscriptionId": subscription_id,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(())
    }

    /// Reads local file bytes from a local filesystem path or `file://` URI (20 MiB cap).
    pub(super) async fn read_local_file_bytes_impl(
        this: Instance<Self>,
        uri_or_path: String,
    ) -> Result<LocalFileReadDto, String> {
        let _ = this;
        #[cfg(target_arch = "wasm32")]
        {
            read_local_file_bytes(&uri_or_path)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            client_runtime()
                .spawn_blocking(move || read_local_file_bytes(&uri_or_path))
                .await
                .map_err(|err| format!("read_local_file_bytes task join error: {err}"))?
        }
    }

    /// Issues a short-lived one-shot HTTP download token (`file_download_token_request`).
    pub(super) async fn file_download_token_impl(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<FileDownloadTokenDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "file_download_token_request",
                "cwd": cwd,
                "path": path,
            }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_download_token(&resp))
    }

    /// Uploads a file via `256 KiB` sequential binary `file-transfer` (`0x10`–`0x12`) frames.
    pub(super) async fn file_upload_impl(
        this: Instance<Self>,
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<FileUploadResultDto, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, file_name, mime_type, bytes);
            Err(feature_unavailable_error(
                "HostApi.fileUpload",
                "binary WS upload is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            let resp = client_runtime()
                .spawn(async move {
                    conn.upload_file_binary(&file_name, &mime_type, bytes, Duration::from_secs(60))
                        .await
                })
                .await
                .map_err(|err| format!("upload task join error: {err}"))??;
            Ok(parse_file_upload_result(&resp))
        }
    }
}
