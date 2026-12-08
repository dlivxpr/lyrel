//! Dual-endpoint SFTP / remote file transfer panel backed by `lyrel-host::Host`
//! (`LocalHost`, `NextRemoteHost`, and `SftpHost` over `lyrel-sftp`).
//!
//! All file operations go through [`SharedHost`] so the GUI never touches
//! remote paths with `std::fs` and works identically across local, managed
//! Next remote, and bare-SSH SFTP targets.

use std::path::{Path, PathBuf};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div,
};
use lyrel_foundation::host::{Entry, SharedHost};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TransferDirection {
    Upload,
    Download,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TransferRecord {
    pub(crate) direction: TransferDirection,
    pub(crate) source: PathBuf,
    pub(crate) destination: PathBuf,
    pub(crate) bytes: usize,
    pub(crate) status: String,
}

/// Interactive SFTP browser and transfer manager pairing a local host with a
/// target remote host (`NextRemoteHost` or `lyrel_host::SftpHost`).
pub(crate) struct SftpPanel {
    local_host: SharedHost,
    remote_host: SharedHost,
    local_dir: PathBuf,
    remote_dir: PathBuf,
    local_entries: Vec<Entry>,
    remote_entries: Vec<Entry>,
    remote_path_input: Entity<InputState>,
    new_folder_input: Entity<InputState>,
    creating_remote_folder: bool,
    _remote_path_sub: Subscription,
    _new_folder_sub: Subscription,
    transfers: Vec<TransferRecord>,
    status_message: Option<String>,
}

#[allow(dead_code)]
impl SftpPanel {
    pub(crate) fn new(
        local_host: SharedHost,
        remote_host: SharedHost,
        local_dir: PathBuf,
        remote_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let remote_path_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Remote path...");
            input.set_value(remote_dir.to_string_lossy().into_owned(), window, cx);
            input
        });
        let remote_path_sub = cx.subscribe_in(
            &remote_path_input,
            window,
            |this, input, event, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let next = PathBuf::from(input.read(cx).value().trim());
                    if !next.as_os_str().is_empty() {
                        this.remote_dir = next;
                        this.refresh(cx);
                    }
                }
            },
        );

        let new_folder_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("New remote folder name..."));
        let new_folder_sub = cx.subscribe_in(
            &new_folder_input,
            window,
            |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().trim().to_string();
                    this.creating_remote_folder = false;
                    if !name.is_empty() {
                        let target = this.remote_host.join(&this.remote_dir, &name);
                        let rh = this.remote_host.clone();
                        match crate::ui::off_ui_thread(move || rh.create_dir(&target, true)) {
                            Ok(()) => {
                                this.status_message = Some(format!("Created {name}"));
                                this.refresh(cx);
                            }
                            Err(e) => {
                                this.status_message = Some(format!("mkdir failed: {e}"));
                                cx.notify();
                            }
                        }
                    }
                    input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
                }
            },
        );

        let mut panel = Self {
            local_host,
            remote_host,
            local_dir,
            remote_dir,
            local_entries: Vec::new(),
            remote_entries: Vec::new(),
            remote_path_input,
            new_folder_input,
            creating_remote_folder: false,
            _remote_path_sub: remote_path_sub,
            _new_folder_sub: new_folder_sub,
            transfers: Vec::new(),
            status_message: None,
        };
        panel.reload_sync();
        panel
    }

    pub(crate) fn set_remote_host(
        &mut self,
        remote_host: SharedHost,
        remote_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_host = remote_host;
        self.remote_dir = remote_dir.clone();
        self.remote_path_input.update(cx, |input, cx| {
            input.set_value(remote_dir.to_string_lossy().into_owned(), window, cx);
        });
        self.refresh(cx);
    }

    pub(crate) fn set_remote_host_without_window(
        &mut self,
        remote_host: SharedHost,
        remote_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.remote_host = remote_host;
        self.remote_dir = remote_dir;
        self.refresh(cx);
    }

    pub(crate) fn transfers(&self) -> &[TransferRecord] {
        &self.transfers
    }

    pub(crate) fn remote_entries(&self) -> &[Entry] {
        &self.remote_entries
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.reload_sync();
        cx.notify();
    }

    /// Uploads a file from `local_host` to `remote_host` inside `self.remote_dir`.
    pub(crate) fn upload_file(
        &mut self,
        local_name: &str,
        cx: &mut Context<Self>,
    ) -> std::io::Result<TransferRecord> {
        let src = self.local_host.join(&self.local_dir, local_name);
        let dst = self.remote_host.join(&self.remote_dir, local_name);
        let lh = self.local_host.clone();
        let rh = self.remote_host.clone();
        let src_c = src.clone();
        let dst_c = dst.clone();
        let len = crate::ui::off_ui_thread(move || {
            let bytes = lh.read_file(&src_c, 64 * 1024 * 1024)?;
            let n = bytes.len();
            rh.write_file(&dst_c, &bytes)?;
            Ok::<usize, std::io::Error>(n)
        })?;
        let record = TransferRecord {
            direction: TransferDirection::Upload,
            source: src,
            destination: dst,
            bytes: len,
            status: "已完成".into(),
        };
        self.transfers.insert(0, record.clone());
        self.transfers.truncate(32);
        self.status_message = Some(format!("已上传 {local_name} ({} B)", record.bytes));
        self.refresh(cx);
        Ok(record)
    }

    /// Downloads a file from `remote_host` into `self.local_dir` on `local_host`.
    pub(crate) fn download_file(
        &mut self,
        remote_name: &str,
        cx: &mut Context<Self>,
    ) -> std::io::Result<TransferRecord> {
        let src = self.remote_host.join(&self.remote_dir, remote_name);
        let dst = self.local_host.join(&self.local_dir, remote_name);
        let lh = self.local_host.clone();
        let rh = self.remote_host.clone();
        let src_c = src.clone();
        let dst_c = dst.clone();
        let len = crate::ui::off_ui_thread(move || {
            let bytes = rh.read_file(&src_c, 64 * 1024 * 1024)?;
            let n = bytes.len();
            lh.write_file(&dst_c, &bytes)?;
            Ok::<usize, std::io::Error>(n)
        })?;
        let record = TransferRecord {
            direction: TransferDirection::Download,
            source: src,
            destination: dst,
            bytes: len,
            status: "已完成".into(),
        };
        self.transfers.insert(0, record.clone());
        self.transfers.truncate(32);
        self.status_message = Some(format!("已下载 {remote_name} ({} B)", record.bytes));
        self.refresh(cx);
        Ok(record)
    }

    fn reload_sync(&mut self) {
        self.local_entries = read_sorted(&self.local_host, &self.local_dir);
        self.remote_entries = read_sorted(&self.remote_host, &self.remote_dir);
    }
}

fn read_sorted(host: &SharedHost, dir: &Path) -> Vec<Entry> {
    let host = host.clone();
    let dir = dir.to_path_buf();
    let mut entries =
        crate::ui::off_ui_thread(move || host.read_dir(&dir, None).unwrap_or_default());
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    entries
}

impl Render for SftpPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("SFTP Transfers"),
            )
            .child(
                div()
                    .id("sftp-refresh")
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .text_xs()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.refresh(cx)),
                    )
                    .child("↻"),
            );

        let is_zh = lyrel_ui_base::i18n::current_language_code() == "zh-CN";
        let mut remote_list = div()
            .id("sftp-remote-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!(
                                "{} ({})",
                                if is_zh { "远端" } else { "Remote" },
                                self.remote_dir.display()
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id("sftp-remote-mkdir")
                                    .px_1p5()
                                    .rounded_sm()
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.creating_remote_folder =
                                                !this.creating_remote_folder;
                                            if this.creating_remote_folder {
                                                this.new_folder_input.update(cx, |i, cx| {
                                                    i.focus(window, cx);
                                                });
                                            }
                                            cx.notify();
                                        }),
                                    )
                                    .child("+ 📁"),
                            )
                            .child(
                                div()
                                    .id("sftp-remote-up")
                                    .px_1p5()
                                    .rounded_sm()
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            if let Some(parent) = this.remote_dir.parent() {
                                                this.remote_dir = parent.to_path_buf();
                                                let next =
                                                    this.remote_dir.to_string_lossy().into_owned();
                                                this.remote_path_input.update(cx, |inp, cx| {
                                                    inp.set_value(next, window, cx);
                                                });
                                                this.refresh(cx);
                                            }
                                        }),
                                    )
                                    .child(".."),
                            ),
                    ),
            );
        if self.creating_remote_folder {
            remote_list = remote_list.child(
                div()
                    .flex_none()
                    .py_1()
                    .child(Input::new(&self.new_folder_input)),
            );
        }
        for (idx, entry) in self.remote_entries.iter().enumerate() {
            let name = entry.name.clone();
            let name_del = entry.name.clone();
            let is_dir = entry.is_dir;
            remote_list = remote_list.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "sftp-remote-{idx}"
                    ))))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .py_0p5()
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{} {}",
                        if is_dir { "📁" } else { "📄" },
                        entry.name
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "sftp-dl-{idx}"
                                    ))))
                                    .px_1p5()
                                    .rounded_sm()
                                    .bg(theme.secondary)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            if is_dir {
                                                this.remote_dir =
                                                    this.remote_host.join(&this.remote_dir, &name);
                                                let next =
                                                    this.remote_dir.to_string_lossy().into_owned();
                                                this.remote_path_input.update(cx, |inp, cx| {
                                                    inp.set_value(next, window, cx);
                                                });
                                                this.refresh(cx);
                                            } else if let Err(err) = this.download_file(&name, cx) {
                                                this.status_message =
                                                    Some(format!("Download error: {err}"));
                                                cx.notify();
                                            }
                                        }),
                                    )
                                    .child(if is_dir {
                                        if is_zh { "打开" } else { "Open" }
                                    } else if is_zh {
                                        "↓ 下载"
                                    } else {
                                        "↓ Pull"
                                    }),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "sftp-rm-{idx}"
                                    ))))
                                    .px_1()
                                    .rounded_sm()
                                    .text_color(theme.muted_foreground)
                                    .hover(|s| s.text_color(theme.danger))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            let target =
                                                this.remote_host.join(&this.remote_dir, &name_del);
                                            let rh = this.remote_host.clone();
                                            match crate::ui::off_ui_thread(move || {
                                                rh.remove(&target, is_dir)
                                            }) {
                                                Ok(()) => {
                                                    this.status_message =
                                                        Some(format!("Removed {name_del}"));
                                                    this.refresh(cx);
                                                }
                                                Err(e) => {
                                                    this.status_message =
                                                        Some(format!("Remove error: {e}"));
                                                    cx.notify();
                                                }
                                            }
                                        }),
                                    )
                                    .child("×"),
                            ),
                    ),
            );
        }

        let mut local_list = div()
            .id("sftp-local-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!(
                                "{} ({})",
                                if is_zh { "本地" } else { "Local" },
                                self.local_dir.display()
                            )),
                    )
                    .child(
                        div()
                            .id("sftp-local-up")
                            .px_1p5()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .text_xs()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(parent) = this.local_dir.parent() {
                                        this.local_dir = parent.to_path_buf();
                                        this.refresh(cx);
                                    }
                                }),
                            )
                            .child(".."),
                    ),
            );
        for (idx, entry) in self.local_entries.iter().enumerate() {
            let name = entry.name.clone();
            let is_dir = entry.is_dir;
            local_list = local_list.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "sftp-local-{idx}"
                    ))))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .py_0p5()
                    .child(div().flex_1().min_w_0().truncate().child(if is_dir {
                        format!("📁 {}", entry.name)
                    } else {
                        format!("📄 {}", entry.name)
                    }))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "sftp-ul-{idx}"
                            ))))
                            .px_1p5()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if is_dir {
                                        this.local_dir =
                                            this.local_host.join(&this.local_dir, &name);
                                        this.refresh(cx);
                                    } else if let Err(err) = this.upload_file(&name, cx) {
                                        this.status_message = Some(format!("上传失败：{err}"));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(if is_dir {
                                if is_zh { "打开" } else { "Open" }
                            } else if is_zh {
                                "↑ 上传"
                            } else {
                                "↑ Push"
                            }),
                    ),
            );
        }

        let _ = window;
        let mut root = div()
            .id("sftp-panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(
                div()
                    .px_2()
                    .py_1()
                    .child(Input::new(&self.remote_path_input)),
            );

        if let Some(status) = &self.status_message {
            root = root.child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(theme.info)
                    .child(status.clone()),
            );
        }

        root.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(remote_list)
                .child(local_list),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn sftp_panel_uploads_and_downloads_between_hosts(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let local_tmp = tempfile::tempdir().unwrap();
        let remote_tmp = tempfile::tempdir().unwrap();
        let host = lyrel_host::local::shared();
        host.write_file(&local_tmp.path().join("deploy.sh"), b"#!/bin/sh\necho ok\n")
            .unwrap();
        host.write_file(&remote_tmp.path().join("remote.log"), b"started\n")
            .unwrap();

        let (panel, cx) = cx.add_window_view(|window, cx| {
            SftpPanel::new(
                host.clone(),
                host.clone(),
                local_tmp.path().to_path_buf(),
                remote_tmp.path().to_path_buf(),
                window,
                cx,
            )
        });

        panel.update_in(cx, |this, _window, cx| {
            let up = this.upload_file("deploy.sh", cx).unwrap();
            assert_eq!(up.direction, TransferDirection::Upload);
            assert!(this.remote_entries().iter().any(|e| e.name == "deploy.sh"));

            let down = this.download_file("remote.log", cx).unwrap();
            assert_eq!(down.direction, TransferDirection::Download);
            assert_eq!(this.transfers().len(), 2);
            assert_eq!(
                host.read_file(&local_tmp.path().join("remote.log"), 1024)
                    .unwrap(),
                b"started\n"
            );
        });
    }
}
