//! Remote File Tree transfer progress and cancellation state & tray UI.
//!
//! Renders at the bottom of the File Tree when streaming remote uploads or
//! downloads are running or recently finished, using the same visual language
//! as the SFTP transfer tray (`docs/design-system.md`): body ink progress bar
//! on a muted track, danger on error, cancel button while running, and reveal
//! button for completed downloads.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, Window, div, px, rems};
use lyrel_core::host::transfer::CancelToken;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

use super::FileTree;
use crate::ui::file_copy::TransferProgress;
use crate::ui::right_panel::{META, ROW_INSET};
use crate::ui::sftp::human_size;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileTransferKind {
    Upload,
    Download,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileTransferState {
    Running,
    Done,
    Cancelled,
    Error(String),
}

#[derive(Clone, Debug)]
pub(crate) struct FileTransferJob {
    pub(crate) id: u64,
    pub(crate) kind: FileTransferKind,
    pub(crate) label: String,
    pub(crate) bytes_done: u64,
    pub(crate) bytes_total: u64,
    pub(crate) state: FileTransferState,
    pub(crate) cancel: CancelToken,
    pub(crate) local_target: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct FileTransferTray {
    jobs: Vec<FileTransferJob>,
    next_id: u64,
    expanded: bool,
}

impl FileTransferTray {
    pub(crate) fn start(&mut self, kind: FileTransferKind, label: String) -> (u64, CancelToken) {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        let cancel = CancelToken::default();
        self.jobs.push(FileTransferJob {
            id,
            kind,
            label,
            bytes_done: 0,
            bytes_total: 0,
            state: FileTransferState::Running,
            cancel: cancel.clone(),
            local_target: None,
        });
        self.expanded = true;
        (id, cancel)
    }

    pub(crate) fn update_progress(&mut self, id: u64, progress: TransferProgress) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            if !progress.current.is_empty() {
                job.label = progress.current;
            }
            job.bytes_done = progress.bytes_done;
            job.bytes_total = progress.bytes_total;
        }
    }

    pub(crate) fn finish_done(&mut self, id: u64, local_target: Option<PathBuf>) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            if job.bytes_total > 0 {
                job.bytes_done = job.bytes_total;
            }
            job.state = FileTransferState::Done;
            job.local_target = local_target;
        }
    }

    pub(crate) fn finish_cancelled(&mut self, id: u64) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.state = FileTransferState::Cancelled;
        }
    }

    pub(crate) fn finish_error(&mut self, id: u64, error: String) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.state = FileTransferState::Error(error);
        }
    }

    pub(crate) fn remove(&mut self, id: u64) {
        self.jobs.retain(|j| j.id != id);
    }

    pub(crate) fn cancel(&mut self, id: u64) -> bool {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id)
            && matches!(job.state, FileTransferState::Running)
        {
            job.cancel.cancel();
            return true;
        }
        false
    }

    pub(crate) fn clear_finished(&mut self) {
        self.jobs
            .retain(|j| matches!(j.state, FileTransferState::Running));
    }

    #[cfg(test)]
    pub(crate) fn jobs(&self) -> &[FileTransferJob] {
        &self.jobs
    }

    pub(crate) fn render(
        &self,
        _window: &mut Window,
        cx: &mut Context<FileTree>,
    ) -> Option<AnyElement> {
        if self.jobs.is_empty() {
            return None;
        }
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let danger = cx.theme().danger;
        let track = cx.theme().muted;

        let running = self
            .jobs
            .iter()
            .filter(|j| matches!(j.state, FileTransferState::Running))
            .count();
        let failed = self
            .jobs
            .iter()
            .filter(|j| matches!(j.state, FileTransferState::Error(_)))
            .count();
        let has_finished = running < self.jobs.len();

        let (done_sum, total_sum) = self
            .jobs
            .iter()
            .filter(|j| matches!(j.state, FileTransferState::Running))
            .fold((0u64, 0u64), |(d, tot), j| {
                (
                    d.saturating_add(j.bytes_done),
                    tot.saturating_add(j.bytes_total),
                )
            });
        let overall_pct = if total_sum > 0 {
            ((done_sum as f64 / total_sum as f64) * 100.0).min(100.0)
        } else {
            0.0
        };

        let summary = if running > 0 {
            t_fmt(
                L10nKey::SftpTransferSummaryRunning,
                &[
                    ("count", &running.to_string()),
                    ("pct", &format!("{overall_pct:.0}")),
                ],
            )
        } else if failed > 0 {
            t_fmt(
                L10nKey::SftpTransferSummaryFailed,
                &[("count", &failed.to_string())],
            )
        } else {
            t(L10nKey::SftpTransferSummaryIdle).to_string()
        };
        let summary_color = if running > 0 {
            foreground
        } else if failed > 0 {
            danger
        } else {
            muted
        };

        let expanded = self.expanded;
        let head = h_flex()
            .id("file-tree-transfers-head")
            .h(px(28.))
            .px(px(ROW_INSET))
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.transfers.expanded = !this.transfers.expanded;
                cx.notify();
            }))
            .child(
                gpui_kit::component::Icon::new(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px(12.))
                .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(META))
                    .text_color(summary_color)
                    .truncate()
                    .child(summary),
            )
            .when(has_finished, |this| {
                this.child(
                    crate::ui::tab_strip::hit_target(
                        Button::new("file-tree-transfers-clear")
                            .icon(IconName::Close)
                            .xsmall()
                            .ghost(),
                    )
                    .tooltip(t(L10nKey::Close))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.transfers.clear_finished();
                        cx.notify();
                    })),
                )
            });

        let underline = div().h(px(2.)).w_full().bg(track).child(
            div()
                .h_full()
                .w(gpui_kit::relative(overall_pct as f32 / 100.0))
                .bg(foreground),
        );

        let body: Option<Div> = expanded.then(|| {
            v_flex()
                .px(px(ROW_INSET))
                .pb_2()
                .gap_2()
                .children(self.jobs.iter().map(|job| render_job(job, cx)))
        });

        Some(
            v_flex()
                .id("file-tree-transfers-tray")
                .border_t_1()
                .border_color(border)
                .child(head)
                .when(running > 0 && !expanded, |this| this.child(underline))
                .children(body)
                .into_any_element(),
        )
    }
}

fn render_job(job: &FileTransferJob, cx: &mut Context<FileTree>) -> Div {
    let foreground = cx.theme().foreground;
    let track = cx.theme().muted;
    let danger = cx.theme().danger;
    let success = cx.theme().success;
    let muted = cx.theme().muted_foreground;
    let arrow = match job.kind {
        FileTransferKind::Upload => "↑",
        FileTransferKind::Download => "↓",
    };
    let pct = if job.bytes_total > 0 {
        ((job.bytes_done as f64 / job.bytes_total as f64) * 100.0).min(100.0)
    } else if matches!(job.state, FileTransferState::Done) {
        100.0
    } else {
        0.0
    };
    let status = match &job.state {
        FileTransferState::Running => t_fmt(
            L10nKey::SftpTransferProgress,
            &[
                ("done", &human_size(job.bytes_done)),
                ("total", &human_size(job.bytes_total)),
                ("pct", &format!("{pct:.0}")),
            ],
        ),
        FileTransferState::Done => t(L10nKey::SftpTransferDone).to_string(),
        FileTransferState::Cancelled => t(L10nKey::SftpTransferCancelled).to_string(),
        FileTransferState::Error(msg) => msg.clone(),
    };
    let status_color = match job.state {
        FileTransferState::Error(_) => danger,
        FileTransferState::Done => success,
        _ => muted,
    };
    let bar_color = if matches!(job.state, FileTransferState::Error(_)) {
        danger
    } else {
        foreground
    };
    let job_id = job.id;
    let running = matches!(job.state, FileTransferState::Running);
    let reveal_target = if matches!(job.state, FileTransferState::Done)
        && matches!(job.kind, FileTransferKind::Download)
    {
        job.local_target.clone()
    } else {
        None
    };

    v_flex()
        .gap_0p5()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems(META))
                        .text_color(foreground)
                        .truncate()
                        .child(format!("{arrow} {}", job.label)),
                )
                .when_some(reveal_target, |this, target| {
                    this.child(
                        crate::ui::tab_strip::hit_target(
                            Button::new(("file-tree-reveal-job", job_id as usize))
                                .icon(IconName::FolderOpen)
                                .xsmall()
                                .ghost(),
                        )
                        .tooltip(crate::ui::right_panel::reveal_label())
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.reveal_local_path(&target, cx);
                        })),
                    )
                })
                .when(running, |this| {
                    this.child(
                        crate::ui::tab_strip::hit_target(
                            Button::new(("file-tree-cancel-job", job_id as usize))
                                .icon(IconName::Close)
                                .xsmall()
                                .ghost(),
                        )
                        .tooltip(t(L10nKey::Cancel))
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            this.cancel_transfer(job_id, cx);
                        })),
                    )
                }),
        )
        .child(
            div()
                .text_size(rems(META))
                .text_color(status_color)
                .truncate()
                .child(status),
        )
        .when(
            running || matches!(job.state, FileTransferState::Error(_)),
            |this| {
                this.child(
                    div().h(px(2.)).w_full().bg(track).child(
                        div()
                            .h_full()
                            .w(gpui_kit::relative(pct as f32 / 100.0))
                            .bg(bar_color),
                    ),
                )
            },
        )
}
