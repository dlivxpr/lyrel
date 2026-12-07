//! 剪贴板权限、输入路由与文件投递的 GPUI 适配。
//!
//! `TerminalView` 保持 pane、焦点和附件 identity；准备与上传状态仍由
//! `terminal::paste` 持有。所有动作、菜单、composer 和拖放入口共用这里的投递路径。
//! 远端剪贴板校验捕获既有 generation，relink 后的旧结果不会写入新附件。

use super::*;
use crate::legacy_terminal::paste::{
    DeliveryTargetKind, DeliveryTargetSnapshot, DeliveryVerdict, PasteUploads,
    RemoteUploadProgress, clipboard_paths, completed_remote_paths, format_incomplete_batch_details,
    local_path_for_pane, pasted_paths_text, remote_paste_spec, stages_clipboard_image,
    write_clipboard_image,
};
use crate::legacy_terminal::prompt_input::bytes::paste_bytes;
use gpui_kit::ClipboardEntry;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use lyrel_core::host::transfer::{BatchTransferSummary, CancelToken, TransferOutcome};
use std::sync::{Arc, Mutex};

/// In-flight remote upload batch tracked on `TerminalView` so progress and
/// cancellation controls stay visible throughout the transfer (#571).
pub(super) struct ActiveRemoteUpload {
    pub(super) progress: RemoteUploadProgress,
    pub(super) cancel: CancelToken,
    pub(super) sftp_jobs: Arc<Mutex<Vec<u64>>>,
}

/// Fallback state shown in-pane when a remote upload batch finished after the
/// pane's target program or draft changed (or could not be confirmed).
pub(super) struct RemoteUploadFallback {
    pub(super) copy_text: String,
}

/// Outcome of finalizing a remote upload-then-deliver batch on a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteDeliveryOutcome {
    /// Entire batch completed and target matched: remote paths inserted once
    /// in drop order without stealing focus.
    Delivered,
    /// Entire batch completed but target changed or could not be confirmed:
    /// "Files uploaded" notice with "Copy remote path" action shown instead.
    FallbackCopyRemotePath,
    /// At least one file failed, was cancelled, vanished, stalled, or had an
    /// unknown result: terminal input remained untouched and affected files
    /// were reported.
    Incomplete,
}

fn trim_trailing_spaces(text: &str) -> String {
    text.split('\n')
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether this pane may hand a remote program's image to the system clipboard.
///
/// The daemon is the gate. It holds the `NativeSshSpec` that dialled the host
/// and answers a write the profile forbids with `EPERM` before a byte of image
/// reaches this process; a pane it never granted the permission to sends no
/// `ClipboardWrite` at all. This is a second opinion, and it can only give one
/// when the pane kept a copy of that spec. A pane restored by attaching to its
/// id did not keep one — reading that absence as "forbidden" is what put the
/// permission to sleep on the first restart after the user granted it. So:
/// refuse what this side can see is forbidden, and defer otherwise.
pub(super) fn allows_remote_clipboard_write(
    workspace: Option<&crate::legacy_terminal::route::PaneWorkspace>,
    ssh_spec: Option<&lyrel_core::daemon::protocol::NativeSshSpec>,
) -> bool {
    remote_paste_spec(workspace, ssh_spec).is_none_or(|spec| spec.remote_clipboard_write)
}

/// Whether this pane may answer a clipboard read request (OSC 52 / OSC 5522)
/// with the local system clipboard. Authorized independently from writes:
/// remote panes default to `false` so remote programs cannot exfiltrate
/// clipboard contents even when clipboard writes are permitted, unless
/// `Config::allow_remote_clipboard_read` is explicitly enabled (#550).
pub(super) fn allows_remote_clipboard_read(
    workspace: Option<&crate::legacy_terminal::route::PaneWorkspace>,
    ssh_spec: Option<&lyrel_core::daemon::protocol::NativeSshSpec>,
    allow_remote_read: bool,
) -> bool {
    remote_paste_spec(workspace, ssh_spec).is_none() || allow_remote_read
}

fn validate_remote_clipboard_image(
    write: lyrel_core::core::clipboard::ClipboardWrite,
) -> Result<(gpui_kit::Image, Option<String>), String> {
    let (gpui_format, image_format) = match write.mime.as_str() {
        "image/png" => (gpui_kit::ImageFormat::Png, image::ImageFormat::Png),
        "image/jpeg" | "image/jpg" => (gpui_kit::ImageFormat::Jpeg, image::ImageFormat::Jpeg),
        "image/gif" => (gpui_kit::ImageFormat::Gif, image::ImageFormat::Gif),
        "image/webp" => (gpui_kit::ImageFormat::Webp, image::ImageFormat::WebP),
        _ => return Err("unsupported image MIME type".into()),
    };
    if image::guess_format(&write.data).ok() != Some(image_format) {
        return Err("image signature does not match its MIME type".into());
    }

    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(&write.data), image_format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|e| format!("invalid or oversized image: {e}"))?;

    Ok((
        gpui_kit::Image::from_bytes(gpui_format, write.data),
        write.id,
    ))
}

impl TerminalView {
    pub fn poll_remote_clipboard_write(&mut self, cx: &mut Context<Self>) {
        if self.remote_clipboard_write_in_flight.is_some() {
            return;
        }
        let write = loop {
            let Some(write) = self.terminal.pop_clipboard_write() else {
                return;
            };
            if allows_remote_clipboard_write(self.workspace.as_ref(), self.ssh_spec.as_deref()) {
                break write;
            }
            self.terminal.finish_clipboard_write();
            self.terminal.write(lyrel_core::core::clipboard::response(
                write.id.as_deref(),
                "EPERM",
            ));
        };

        let generation = self.remote_clipboard_write_generation;
        self.remote_clipboard_write_in_flight = Some(generation);
        let request_id = write.id.clone();
        if lyrel_core::core::clipboard::is_text_mime(&write.mime) {
            self.remote_clipboard_write_in_flight = None;
            self.terminal.finish_clipboard_write();
            match String::from_utf8(write.data) {
                Ok(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    if request_id.is_some() {
                        self.terminal.write(lyrel_core::core::clipboard::response(
                            request_id.as_deref(),
                            "DONE",
                        ));
                    }
                }
                Err(_) => {
                    if request_id.is_some() {
                        self.terminal.write(lyrel_core::core::clipboard::response(
                            request_id.as_deref(),
                            "EINVAL",
                        ));
                    }
                }
            }
            self.poll_remote_clipboard_write(cx);
            return;
        }
        cx.spawn(async move |view, cx| {
            let validated = cx
                .background_spawn(async move { validate_remote_clipboard_image(write) })
                .await;
            view.update(cx, |view, cx| {
                if view.remote_clipboard_write_in_flight != Some(generation) {
                    return;
                }
                view.remote_clipboard_write_in_flight = None;
                view.terminal.finish_clipboard_write();
                match validated {
                    Ok((image, id)) => {
                        cx.write_to_clipboard(ClipboardItem::new_image(&image));
                        view.terminal
                            .write(lyrel_core::core::clipboard::response(id.as_deref(), "DONE"));
                    }
                    Err(reason) => {
                        log::warn!("refusing remote clipboard image: {reason}");
                        view.terminal.write(lyrel_core::core::clipboard::response(
                            request_id.as_deref(),
                            "EINVAL",
                        ));
                    }
                }
                view.poll_remote_clipboard_write(cx);
            })
            .ok();
        })
        .detach();
    }

    /// `AlternatePaste`, with the grid asked again before it pastes.
    ///
    /// The `!alt_screen` half of the binding's context comes from the frame
    /// that was last *painted*, and gpui matches keystrokes against that frame
    /// — so a program that took the alternate screen after the last paint is
    /// still "at a prompt" as far as the keymap is concerned. One frame is
    /// enough: the keystroke that launches a full-screen program and the
    /// Ctrl+V after it can land either side of a paint. Pasting there is not a
    /// mistake the user can take back — vim in normal mode runs the clipboard
    /// as commands — so the last word belongs to the terminal mode, not to the
    /// frame. Propagating hands the chord on to `on_key_down`, which encodes it
    /// as the SYN the program is waiting for.
    pub fn alternate_paste(&mut self, cx: &mut Context<Self>) {
        if self.on_alt_screen() {
            cx.propagate();
            return;
        }
        self.paste_from_clipboard(cx);
    }

    pub fn paste(&mut self, text: String, cx: &mut Context<Self>) {
        if !self.accepts_input(cx) {
            return;
        }
        // The agent's input is under the box, so a paste meant for it goes
        // into the box — out of sight under it, it would be sent unseen.
        if self.composer_takes_typing(&text, cx) {
            return;
        }
        // Same reason as `commit_text`: what is pasted lands on the prompt, so
        // the prompt is what has to be on screen. Neither branch below moved
        // the viewport, and a paste is a bigger change than a keystroke to
        // make out of sight. This also clears the selection, which the tail of
        // this function used to do on its own.
        self.jump_to_prompt();
        if self.input_active() {
            self.input
                .paste_editor(&text, &mut self.history, &mut self.completion);
            self.lifecycle.show_cursor();
            cx.notify();
            return;
        }
        let bracketed = self
            .terminal
            .term
            .lock()
            .mode()
            .contains(Mode::BRACKETED_PASTE);
        self.write_gap_text(&text, paste_bytes(&text, bracketed), true, cx);
        cx.notify();
    }
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let cfg = cx.global::<Config>();
        let text = self.visible_selection_text();
        if let Some(mut text) = text {
            if cfg.clipboard_trim_trailing_spaces {
                text = trim_trailing_spaces(&text);
            }
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    pub fn copy_contextual(&mut self, clear_on_copy: bool, cx: &mut Context<Self>) -> bool {
        if self.input_active()
            && let Some(text) = self.input.editor().selected_text()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            if clear_on_copy {
                self.input.editor_mut().clear_selection();
                cx.notify();
            }
            return true;
        }
        if self.has_selection() {
            self.copy_selection(cx);
            if clear_on_copy {
                self.clear_visible_selection();
                cx.notify();
            }
            return true;
        }
        false
    }
    pub fn cut_contextual(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.input_active() {
            return false;
        }
        if let Some(text) = self.input.editor().selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.input.editor_mut().delete_selection();
            self.close_completion();
            self.lifecycle.show_cursor();
            cx.notify();
        }
        true
    }

    pub fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let paths = clipboard_paths(&item);
        if !paths.is_empty() {
            self.paste_local_paths(paths, cx);
            return;
        }
        if let Some(text) = item.text() {
            self.paste(text, cx);
            return;
        }
        if self.input_active() {
            return;
        }
        if let Some(img) = item.entries().iter().find_map(|e| match e {
            ClipboardEntry::Image(img) => Some(img),
            _ => None,
        }) {
            self.paste_clipboard_image(img, cx);
        }
    }

    pub fn drop_files(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.paste_local_paths(paths.paths().to_vec(), cx);
    }

    /// A row dragged out of a remote Files tree names a file on that remote,
    /// not here: there is nothing to upload, and the path is pasted as the
    /// tree spells it.
    pub fn drop_remote_path(
        &mut self,
        drag: &lyrel_ui_base::file_drag::RemotePathDrag,
        cx: &mut Context<Self>,
    ) {
        self.paste_paths(vec![drag.path.to_string_lossy().into_owned()], cx);
    }

    /// Paste paths already spelled the way the pane's host reads them: into
    /// the composer as attachments when it has the keyboard, and as shell
    /// words onto the line otherwise. Every route that turns files into
    /// something to paste — a drop, a copied file, a screenshot, an upload to
    /// a remote pane — ends here.
    fn paste_paths(&mut self, spelled: Vec<String>, cx: &mut Context<Self>) {
        self.paste_paths_with_focus(spelled, true, cx);
    }

    fn paste_paths_with_focus(
        &mut self,
        spelled: Vec<String>,
        steal_focus: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(spelled) = self.composer_takes_paths_with_focus(spelled, steal_focus, cx) else {
            return;
        };
        let text = pasted_paths_text(&spelled, self.shell_program().as_deref());
        self.paste(text, cx);
    }

    /// Capture the pane, receiving program, and draft identity at the start of
    /// an asynchronous remote upload-then-deliver batch (#571).
    pub fn capture_delivery_target(&self, cx: &App) -> DeliveryTargetSnapshot {
        let kind = if self.composer_takes_files() {
            DeliveryTargetKind::Composer {
                agent: self.terminal.foreground_agent(),
                submit_epoch: self.composer_submit_epoch,
                draft_text: self.composer_draft_snapshot(cx),
            }
        } else if self.input_active() {
            DeliveryTargetKind::PromptInput {
                prompt_cycle: self.terminal.prompt_cycle(),
                prompt_seq: self.terminal.prompt_seq(),
                submit_epoch: self.draft_submit_epoch,
                draft_text: self.input.editor().text().to_string(),
            }
        } else if let Some(agent) = self.terminal.foreground_agent() {
            DeliveryTargetKind::ForegroundAgent {
                agent,
                session_id: self.terminal.agent_session().and_then(|s| s.session_id),
                alt_screen: self.on_alt_screen(),
                pty_input_epoch: self.pty_input_epoch,
            }
        } else {
            DeliveryTargetKind::Unverifiable
        };
        DeliveryTargetSnapshot {
            pane_id: self.pane_id,
            host_id: self.host_id,
            kind,
        }
    }

    /// Snapshot of currently in-flight remote upload batches for this pane.
    pub fn remote_upload_progress(&self) -> Vec<RemoteUploadProgress> {
        self.remote_uploads
            .iter()
            .map(|u| u.progress.clone())
            .collect()
    }

    /// Cancel an in-flight remote upload batch by id. Trips the shared
    /// [`CancelToken`] and cancels any started SFTP transfer jobs off-thread.
    pub fn cancel_remote_upload(&mut self, batch_id: u64, cx: &mut Context<Self>) -> bool {
        let Some(upload) = self
            .remote_uploads
            .iter_mut()
            .find(|u| u.progress.batch_id == batch_id)
        else {
            return false;
        };
        upload.progress.cancelled = true;
        upload.cancel.cancel();
        let jobs: Vec<u64> = upload
            .sftp_jobs
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if !jobs.is_empty() {
            cx.background_spawn(async move {
                for job_id in jobs {
                    let _ = crate::legacy_terminal::RemoteTerminal::sftp_transfer_cancel(job_id);
                }
            })
            .detach();
        }
        cx.notify();
        true
    }

    /// Cancel every in-flight remote upload batch on this pane.
    pub fn cancel_all_remote_uploads(&mut self, cx: &mut Context<Self>) -> usize {
        let ids: Vec<u64> = self
            .remote_uploads
            .iter()
            .map(|u| u.progress.batch_id)
            .collect();
        let mut count = 0;
        for id in ids {
            if self.cancel_remote_upload(id, cx) {
                count += 1;
            }
        }
        count
    }

    /// Remote path text held for the in-pane "Copy remote path" fallback pill,
    /// if one is currently displayed.
    pub fn remote_upload_fallback_text(&self) -> Option<&str> {
        self.remote_upload_fallback
            .as_ref()
            .map(|f| f.copy_text.as_str())
    }

    /// Copy the held fallback remote paths to the system clipboard and clear
    /// the in-pane fallback pill.
    pub fn copy_remote_upload_fallback(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(fallback) = self.remote_upload_fallback.take() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(fallback.copy_text));
        cx.notify();
        true
    }

    fn begin_remote_upload_batch(
        &mut self,
        host_label: String,
        sources: &[std::path::PathBuf],
        cx: &mut Context<Self>,
    ) -> (u64, CancelToken, Arc<Mutex<Vec<u64>>>) {
        self.remote_upload_next_id = self.remote_upload_next_id.wrapping_add(1).max(1);
        let batch_id = self.remote_upload_next_id;
        let cancel = CancelToken::default();
        let sftp_jobs = Arc::new(Mutex::new(Vec::new()));
        let first_name = sources
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.remote_uploads.push(ActiveRemoteUpload {
            progress: RemoteUploadProgress {
                batch_id,
                host_label,
                files_total: sources.len(),
                files_done: 0,
                current_file: first_name,
                bytes_done: 0,
                bytes_total: 0,
                cancelled: false,
            },
            cancel: cancel.clone(),
            sftp_jobs: sftp_jobs.clone(),
        });
        cx.notify();
        (batch_id, cancel, sftp_jobs)
    }

    fn update_remote_upload_progress(
        &mut self,
        batch_id: u64,
        files_done: usize,
        current_file: String,
        bytes_done: u64,
        bytes_total: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self
            .remote_uploads
            .iter_mut()
            .find(|u| u.progress.batch_id == batch_id)
        {
            active.progress.files_done = files_done;
            if !current_file.is_empty() {
                active.progress.current_file = current_file;
            }
            active.progress.bytes_done = bytes_done;
            active.progress.bytes_total = bytes_total;
            cx.notify();
        }
    }

    /// Finalize a completed or interrupted remote upload batch against the
    /// initiation target snapshot (#571).
    ///
    /// Shared by drag-and-drop and downstream file/photo insertion (#574):
    /// - Never touches terminal input if any file did not finish with
    ///   [`TransferOutcome::Completed`]; never pastes invalid local paths.
    /// - Delivers remote paths once in drop order without stealing focus when
    ///   pane, receiving program, and draft match initiation state.
    /// - Shows "Files uploaded" with a "Copy remote path" action when target
    ///   state changed or cannot be confirmed.
    pub fn finish_remote_upload_batch(
        &mut self,
        batch_id: u64,
        host_label: &str,
        snapshot: &DeliveryTargetSnapshot,
        summary: &BatchTransferSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> RemoteDeliveryOutcome {
        self.remote_uploads
            .retain(|u| u.progress.batch_id != batch_id);

        let Some(paths) = completed_remote_paths(summary) else {
            let details = format_incomplete_batch_details(summary);
            let message = t_fmt(
                L10nKey::RemoteUploadIncomplete,
                &[("host", host_label), ("details", &details)],
            );
            let has_failure = summary
                .files
                .iter()
                .any(|f| matches!(f.outcome, TransferOutcome::Failed));
            let note = if has_failure {
                lyrel_ui_base::notification_history::Notification::error(message)
            } else {
                lyrel_ui_base::notification_history::Notification::warning(message)
            }
            .pane(self.owner_workspace(), self.pane_id, self.pane_route().is_local());
            window.notify_app(note, cx);
            cx.notify();
            return RemoteDeliveryOutcome::Incomplete;
        };

        let current = self.capture_delivery_target(cx);
        match snapshot.verify(
            &current,
            self.accepts_input(cx),
            self.terminal.child_exited(),
        ) {
            DeliveryVerdict::Deliver => {
                // Deliver to the original pane without stealing keyboard focus.
                self.paste_paths_with_focus(paths, false, cx);
                cx.notify();
                RemoteDeliveryOutcome::Delivered
            }
            DeliveryVerdict::FallbackCopyRemotePath => {
                let copy_text = pasted_paths_text(&paths, self.shell_program().as_deref())
                    .trim_end()
                    .to_string();
                self.remote_upload_fallback = Some(RemoteUploadFallback {
                    copy_text: copy_text.clone(),
                });
                let message = t_fmt(
                    L10nKey::RemoteUploadFilesUploadedMessage,
                    &[("paths", &copy_text)],
                );
                let click_text = copy_text.clone();
                let action_text = copy_text.clone();
                let pane_entity = cx.entity().downgrade();
                let note = lyrel_ui_base::notification_history::Notification::info(message)
                    .title(t(L10nKey::RemoteUploadFilesUploadedTitle))
                    .autohide(false)
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(click_text.clone()));
                    })
                    .action(move |_, _, cx| {
                        let text = action_text.clone();
                        let pane = pane_entity.clone();
                        Button::new("remote-upload-toast-copy-path")
                            .label(t(L10nKey::RemoteUploadCopyPath))
                            .xsmall()
                            .primary()
                            .on_click(cx.listener(move |toast, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                let _ = pane.update(cx, |view, cx| {
                                    view.remote_upload_fallback = None;
                                    cx.notify();
                                });
                                toast.dismiss(window, cx);
                            }))
                    })
                    .pane(self.owner_workspace(), self.pane_id, self.pane_route().is_local());
                window.notify_app(note, cx);
                cx.notify();
                RemoteDeliveryOutcome::FallbackCopyRemotePath
            }
        }
    }

    /// Floating in-pane progress/cancel pill while a remote upload batch is
    /// running, or the "Files uploaded / Copy remote path" pill after a
    /// target-change fallback.
    pub fn render_remote_upload_notice(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let theme = cx.theme();
        if let Some(active) = self.remote_uploads.last() {
            let batch_id = active.progress.batch_id;
            let done = active
                .progress
                .files_done
                .saturating_add(1)
                .min(active.progress.files_total.max(1));
            let total = active.progress.files_total.max(1);
            let label = if active.progress.bytes_total > 0 {
                let pct = ((active.progress.bytes_done.saturating_mul(100))
                    / active.progress.bytes_total)
                    .min(100);
                t_fmt(
                    L10nKey::RemoteUploadProgressBytes,
                    &[
                        ("done", &done.to_string()),
                        ("total", &total.to_string()),
                        ("name", &active.progress.current_file),
                        ("pct", &pct.to_string()),
                    ],
                )
            } else {
                t_fmt(
                    L10nKey::RemoteUploadProgress,
                    &[
                        ("done", &done.to_string()),
                        ("total", &total.to_string()),
                        ("name", &active.progress.current_file),
                    ],
                )
            };
            return Some(
                h_flex()
                    .id("remote-upload-progress-pill")
                    .occlude()
                    .absolute()
                    .bottom(px(GRID_PAD_Y))
                    .right(px(GRID_PAD_X))
                    .max_w(px(560.))
                    .gap_2()
                    .items_center()
                    .px_3()
                    .py_1()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(label)
                    .child(
                        Button::new("remote-upload-cancel")
                            .label(t(L10nKey::RemoteUploadCancel))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_remote_upload(batch_id, cx);
                            })),
                    ),
            );
        }

        let _fallback = self.remote_upload_fallback.as_ref()?;
        Some(
            h_flex()
                .id("remote-upload-fallback-pill")
                .occlude()
                .absolute()
                .bottom(px(GRID_PAD_Y))
                .right(px(GRID_PAD_X))
                .max_w(px(560.))
                .gap_2()
                .items_center()
                .px_3()
                .py_1()
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child(t(L10nKey::RemoteUploadFilesUploadedTitle))
                .child(
                    Button::new("remote-upload-copy-path")
                        .label(t(L10nKey::RemoteUploadCopyPath))
                        .xsmall()
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_remote_upload_fallback(cx);
                        })),
                )
                .child(
                    Button::new("remote-upload-fallback-dismiss")
                        .icon(IconName::Close)
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.remote_upload_fallback = None;
                            cx.notify();
                        })),
                ),
        )
    }

    /// Paste files that live on this machine so the pane's program can open
    /// them: uploaded first when the pane runs on an SSH host, renamed for a
    /// WSL pane, and pasted as they are everywhere else.
    pub fn paste_local_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        self.paste_local_paths_with(paths, false, cx);
    }

    fn paste_local_paths_with(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        _is_clipboard_image: bool,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        // Every step of an upload is a blocking daemon round trip, which a
        // keystroke handler must not make, so a remote pane pastes from a
        // background task and this returns without touching the line.
        if self.upload_for_remote(paths.clone(), cx) {
            return;
        }
        // The upload declined: a local pane, a WSL pane (either a WSL workspace
        // or a local `wsl.exe` pane whose `workspace` is `None`), which needs a
        // rewrite rather than a transfer, or a workspace with no SSH spec to
        // piggyback on.
        let shares_localhost = self
            .workspace
            .as_ref()
            .is_some_and(|w| w.shares_localhost())
            || (self.host_id.is_local()
                && self
                    .remote_context()
                    .is_some_and(|ctx| ctx.kind == lyrel_core::daemon::protocol::RemoteKind::Wsl));
        let spelled: Vec<String> = paths
            .iter()
            .map(|p| local_path_for_pane(&p.to_string_lossy(), shares_localhost))
            .collect();
        self.paste_paths(spelled, cx);
    }

    fn paste_clipboard_image(&mut self, img: &gpui_kit::Image, cx: &mut Context<Self>) {
        // A screenshot pasted into the composer is one of its attachments,
        // shown as a chip like a copied file. Forwarded as SYN it would land
        // in the agent's own input, hidden under the box.
        if self.composer_takes_files()
            && let Some(path) = write_clipboard_image(img)
        {
            self.paste_local_paths_with(vec![path], true, cx);
            return;
        }
        if self.paste_clipboard_image_as_path(img, cx) {
            return;
        }
        self.terminal.write(vec![0x16]);
        self.clear_visible_selection();
        cx.notify();
    }

    /// Stage the clipboard image and paste a path for it, answering whether
    /// this took the paste over. `false` leaves the caller forwarding SYN —
    /// see [`stages_clipboard_image`] for when that is the better path.
    fn paste_clipboard_image_as_path(
        &mut self,
        img: &gpui_kit::Image,
        cx: &mut Context<Self>,
    ) -> bool {
        let shares_localhost = self
            .workspace
            .as_ref()
            .is_some_and(|w| w.shares_localhost());
        let is_remote = remote_paste_spec(self.workspace.as_ref(), self.ssh_spec.as_deref())
            .is_some()
            || (!self.host_id.is_local() && !shares_localhost);
        if !stages_clipboard_image(is_remote) {
            return false;
        }
        let Some(path) = write_clipboard_image(img) else {
            return false;
        };
        // A macOS pane only gets here when it is remote — a local one returned
        // above — so pasting a path is right on every platform, and staying
        // silent would be the very no-op this route exists to avoid.
        self.paste_local_paths_with(vec![path], true, cx);
        true
    }

    /// Upload local files to the pane's remote host and deliver their remote
    /// paths ONLY after the entire batch finishes uploading (#571). Answers
    /// whether this pane took the paste over; `false` means a local, WSL, or
    /// unreachable pane the caller should paste the local paths for.
    ///
    /// Progress and cancellation stay available throughout the batch. On
    /// completion, paths are inserted once in drop order without stealing focus
    /// when the original pane, receiving program, and draft match initiation
    /// state; otherwise Lyrel shows "Files uploaded" with a "Copy remote path"
    /// action. Failures, cancellations, vanished tasks, stalls, or unknown
    /// results leave terminal input untouched and never paste invalid local
    /// paths.
    fn upload_for_remote(
        &mut self,
        sources: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) -> bool {
        let shares_localhost = self
            .workspace
            .as_ref()
            .is_some_and(|w| w.shares_localhost());
        let spec = remote_paste_spec(self.workspace.as_ref(), self.ssh_spec.as_deref());
        let host_fallback = (!self.host_id.is_local() && !shares_localhost)
            .then(|| {
                let remote_host =
                    lyrel_ui_base::host_registry::HostRegistry::lookup(cx, self.host_id)?;
                let remote_home = lyrel_ui_base::desktop_lookups::home_for_host(cx, self.host_id)?;
                Some((remote_host, remote_home))
            })
            .flatten();

        let snapshot = self.capture_delivery_target(cx);

        let Some(spec) = spec else {
            let Some((remote_host, remote_home)) = host_fallback else {
                return false;
            };
            let host_label = self
                .workspace
                .as_ref()
                .and_then(|w| w.label.clone())
                .unwrap_or_else(|| {
                    lyrel_ui_base::i18n::t(
                        lyrel_ui_base::i18n::L10nKey::SftpPasteRemoteHostFallback,
                    )
                    .to_string()
                });
            let (batch_id, cancel, _) =
                self.begin_remote_upload_batch(host_label.clone(), &sources, cx);
            cx.spawn(async move |this, cx| {
                Self::stage_via_host_fallback(
                    &this,
                    cx,
                    batch_id,
                    cancel,
                    snapshot,
                    remote_host,
                    remote_home,
                    &sources,
                    &host_label,
                )
                .await;
            })
            .detach();
            return true;
        };

        let host = format!("{}@{}", spec.user, spec.host);
        let (batch_id, cancel, sftp_jobs) =
            self.begin_remote_upload_batch(host.clone(), &sources, cx);
        let route = crate::legacy_terminal::route::SftpRoute::new(self.pane_id, self.workspace.clone());
        let prepared = self.remote_paste.prepare(&route, &mut cx.to_async());
        let pane_id = self.pane_id;
        cx.spawn(async move |this, cx| {
            let fail_batch = |sources: &[std::path::PathBuf], reason: &str| {
                BatchTransferSummary::new(
                    sources
                        .iter()
                        .map(|local| {
                            lyrel_core::host::transfer::FileTransferResult::with_outcome(
                                local.to_string_lossy().into_owned(),
                                None,
                                TransferOutcome::Failed,
                                0,
                                Some(reason.to_string()),
                            )
                        })
                        .collect(),
                )
            };

            let prepared = prepared.await;
            if cancel.is_cancelled() {
                let summary = BatchTransferSummary::new(
                    sources
                        .iter()
                        .map(|local| {
                            lyrel_core::host::transfer::FileTransferResult::with_outcome(
                                local.to_string_lossy().into_owned(),
                                None,
                                TransferOutcome::Cancelled,
                                0,
                                None,
                            )
                        })
                        .collect(),
                );
                let _ = this.update_in(cx, |view, window, cx| {
                    view.finish_remote_upload_batch(
                        batch_id, &host, &snapshot, &summary, window, cx,
                    );
                });
                return;
            }
            let dir = match this.update(cx, |view, _| view.remote_paste.prepared(prepared)) {
                Ok(Ok(dir)) => dir,
                Ok(Err(reason)) => {
                    if let Some((remote_host, remote_home)) = host_fallback {
                        Self::stage_via_host_fallback(
                            &this,
                            cx,
                            batch_id,
                            cancel,
                            snapshot,
                            remote_host,
                            remote_home,
                            &sources,
                            &host,
                        )
                        .await;
                    } else {
                        let summary = fail_batch(&sources, &reason);
                        let _ = this.update_in(cx, |view, window, cx| {
                            view.finish_remote_upload_batch(
                                batch_id, &host, &snapshot, &summary, window, cx,
                            );
                        });
                    }
                    return;
                }
                Err(_) => return,
            };
            let started =
                PasteUploads::start(route.clone(), pane_id, dir, sources.clone(), cx).await;
            let uploads = match started {
                Ok(uploads) => uploads,
                Err(reason) => {
                    if let Some((remote_host, remote_home)) = host_fallback {
                        Self::stage_via_host_fallback(
                            &this,
                            cx,
                            batch_id,
                            cancel,
                            snapshot,
                            remote_host,
                            remote_home,
                            &sources,
                            &host,
                        )
                        .await;
                    } else {
                        let summary = fail_batch(&sources, &reason);
                        let _ = this.update_in(cx, |view, window, cx| {
                            view.finish_remote_upload_batch(
                                batch_id, &host, &snapshot, &summary, window, cx,
                            );
                        });
                    }
                    return;
                }
            };
            if let Ok(mut jobs) = sftp_jobs.lock() {
                *jobs = uploads.job_ids();
            }
            let (tx, rx) = smol::channel::unbounded::<(usize, String, u64, u64)>();
            let progress_view = this.clone();
            let progress_task = cx.spawn(async move |cx| {
                while let Ok((files_done, current_file, bytes_done, bytes_total)) = rx.recv().await
                {
                    let _ = progress_view.update(cx, |view, cx| {
                        view.update_remote_upload_progress(
                            batch_id,
                            files_done,
                            current_file,
                            bytes_done,
                            bytes_total,
                            cx,
                        );
                    });
                }
            });
            let summary = uploads
                .wait_all_with_progress(
                    route.clone(),
                    cancel,
                    |files_done, name, bytes_done, bytes_total| {
                        let _ =
                            tx.try_send((files_done, name.to_string(), bytes_done, bytes_total));
                    },
                    cx,
                )
                .await;
            drop(tx);
            progress_task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.finish_remote_upload_batch(batch_id, &host, &snapshot, &summary, window, cx);
            });
        })
        .detach();
        true
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_via_host_fallback(
        this: &gpui_kit::WeakEntity<Self>,
        cx: &mut gpui_kit::AsyncApp,
        batch_id: u64,
        cancel: CancelToken,
        snapshot: DeliveryTargetSnapshot,
        remote_host: lyrel_ui_base::host_ops::SharedHost,
        remote_home: std::path::PathBuf,
        sources: &[std::path::PathBuf],
        host_label: &str,
    ) {
        let (tx, rx) = smol::channel::unbounded::<(usize, String, u64, u64)>();
        let progress_view = this.clone();
        let progress_task = cx.spawn(async move |cx| {
            while let Ok((files_done, current_file, bytes_done, bytes_total)) = rx.recv().await {
                let _ = progress_view.update(cx, |view, cx| {
                    view.update_remote_upload_progress(
                        batch_id,
                        files_done,
                        current_file,
                        bytes_done,
                        bytes_total,
                        cx,
                    );
                });
            }
        });
        let sources_owned = sources.to_vec();
        let summary = lyrel_ui_base::host_ops::off_thread(move || {
            let summary = crate::legacy_terminal::paste::stage_via_host_with_progress(
                &*remote_host,
                &remote_home,
                &sources_owned,
                &cancel,
                |files_done, name, bytes_done, bytes_total| {
                    let _ = tx.try_send((files_done, name.to_string(), bytes_done, bytes_total));
                },
            );
            drop(tx);
            summary
        })
        .await;
        progress_task.await;
        let Some(summary) = summary else {
            return;
        };
        let _ = this.update_in(cx, |view, window, cx| {
            view.finish_remote_upload_batch(batch_id, host_label, &snapshot, &summary, window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pane restored by attaching to its id carries no copy of the spec that
    /// dialled the host. The daemon still has one, and still refuses a write
    /// the profile forbids — so a missing copy here is not a verdict.
    #[test]
    fn a_pane_without_its_own_spec_defers_to_the_daemons_verdict() {
        let mut spec: lyrel_core::daemon::protocol::NativeSshSpec = serde_json::from_str(
            r#"{"host":"build-box","port":22,"user":"me","auth_mode":"auto"}"#,
        )
        .unwrap();
        assert!(!super::allows_remote_clipboard_write(None, Some(&spec)));
        spec.remote_clipboard_write = true;
        assert!(super::allows_remote_clipboard_write(None, Some(&spec)));
        assert!(super::allows_remote_clipboard_write(None, None));
    }

    #[test]
    fn remote_clipboard_read_is_authorized_independently_from_write() {
        let mut spec: lyrel_core::daemon::protocol::NativeSshSpec = serde_json::from_str(
            r#"{"host":"build-box","port":22,"user":"me","auth_mode":"auto"}"#,
        )
        .unwrap();
        // Write enabled does not imply read enabled.
        spec.remote_clipboard_write = true;
        assert!(super::allows_remote_clipboard_write(None, Some(&spec)));
        assert!(!super::allows_remote_clipboard_read(
            None,
            Some(&spec),
            false
        ));
        // Enabling remote read authorizes read even when write is disabled.
        spec.remote_clipboard_write = false;
        assert!(!super::allows_remote_clipboard_write(None, Some(&spec)));
        assert!(super::allows_remote_clipboard_read(None, Some(&spec), true));
        // Local panes always allow read regardless of the remote-read flag.
        assert!(super::allows_remote_clipboard_read(None, None, false));
    }

    #[test]
    fn remote_clipboard_images_must_match_their_declared_mime() {
        let pixel = image::RgbaImage::from_pixel(1, 1, image::Rgba([4, 5, 6, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(pixel)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let valid = lyrel_core::core::clipboard::ClipboardWrite {
            mime: "image/png".into(),
            data: png.clone(),
            id: None,
        };
        assert!(super::validate_remote_clipboard_image(valid).is_ok());

        let mismatched = lyrel_core::core::clipboard::ClipboardWrite {
            mime: "image/jpeg".into(),
            data: png,
            id: None,
        };
        assert!(super::validate_remote_clipboard_image(mismatched).is_err());
    }

    #[test]
    fn trim_trailing_spaces_strips_per_line_and_preserves_structure() {
        assert_eq!(trim_trailing_spaces("a  \nb\t\nc"), "a\nb\nc");
        assert_eq!(trim_trailing_spaces("a  \n"), "a\n");
        assert_eq!(trim_trailing_spaces("a  "), "a");
        assert_eq!(trim_trailing_spaces("  a  "), "  a");
    }
}

#[cfg(test)]
mod consumer_tests;
