//! A separate window keeps legacy links out of Next's persisted workspace.

use gpui_kit::component::{
    ActiveTheme, Disableable as _, Root, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, TitlebarOptions,
    Window, WindowOptions, div,
};
use lyrel_core::client::PaneInfo;
use lyrel_core::client::legacy::{LegacyDaemon, LegacyEndpoint};
use crate::legacy_terminal::remote::{LegacyReplayRange, RemoteTerminal, handshake::PaneHandshake};
use crate::legacy_terminal::view::TerminalView;
use lyrel_ui_base::i18n::{L10nKey, t};

gpui_kit::actions!(lyrel, [OpenLegacySessions]);

fn text(en: &'static str, zh: &'static str) -> &'static str {
    if lyrel_ui_base::i18n::current_language_code() == "zh-CN" {
        zh
    } else {
        en
    }
}

pub(crate) fn menu_name() -> &'static str {
    t(L10nKey::OpenLegacySessions)
}

pub(crate) fn open(cx: &mut App) {
    open_at(None, cx);
}

pub(crate) fn open_at(source_dir: Option<std::path::PathBuf>, cx: &mut App) {
    let title = text("Legacy sessions", "存量会话");
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    if let Err(error) = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| LegacyWindow::new(source_dir, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    }) {
        log::error!("could not open legacy sessions: {error}");
    }
}

struct LegacyWindow {
    source_dir: Option<std::path::PathBuf>,
    source: Option<LegacyDaemon>,
    panes: Vec<PaneInfo>,
    terminal: Option<(u64, Entity<TerminalView>)>,
    pending: bool,
    error: Option<String>,
}

impl LegacyWindow {
    fn new(
        source_dir: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            source_dir,
            source: None,
            panes: Vec::new(),
            terminal: None,
            pending: false,
            error: None,
        };
        this.refresh(window, cx);
        this
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending = true;
        self.error = None;
        let source_dir = self.source_dir.clone();
        let task = cx.background_executor().spawn(async move {
            let endpoint = match source_dir {
                Some(dir) => LegacyEndpoint::at(dir)?,
                None => LegacyEndpoint::discover()?,
            };
            if let Some(next) = lyrel_core::core::config::config_dir_path() {
                endpoint.backup_workspace(&next)?;
            }
            let daemon = endpoint.connect()?;
            let panes = daemon.panes()?;
            std::io::Result::Ok((daemon, panes))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, _window, cx| {
                this.pending = false;
                match result {
                    Ok((source, panes)) => {
                        this.source = Some(source);
                        this.panes = panes;
                    }
                    Err(error) => {
                        this.source = None;
                        this.panes.clear();
                        this.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_terminal(
        &mut self,
        pane: u64,
        controller: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.source.clone() else {
            return;
        };
        self.pending = true;
        self.error = None;
        let task = cx
            .background_executor()
            .spawn(async move { PaneHandshake::open_legacy(&source, pane, controller) });
        cx.spawn_in(window, async move |this, cx| {
            let result: anyhow::Result<RemoteTerminal> = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                match result {
                    Ok(term) => {
                        let view = cx.new(|cx| TerminalView::with_terminal(term, pane, window, cx));
                        cx.observe(&view, |_, _, cx| cx.notify()).detach();
                        this.terminal = Some((pane, view));
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn take_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((pane, view)), Some(source)) = (&self.terminal, &self.source) else {
            return;
        };
        if source.has_in_place_takeover() {
            view.update(cx, |view, _| view.terminal.take_control(false));
            let focus = view.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
        } else {
            self.open_terminal(*pane, true, window, cx);
        }
    }
}

impl Render for LegacyWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border);
        let body = if let Some((pane, view)) = &self.terminal {
            let term = &view.read(cx).terminal;
            let disconnected = term.link_closed();
            let controlling = term.is_controlling();
            let range = match term.legacy_replay_range() {
                Some(LegacyReplayRange::Relative(end)) => {
                    format!("{} 0..{end}", text("Relative bytes", "相对字节"))
                }
                Some(LegacyReplayRange::Sequence { first, end }) => {
                    format!("{} {first}..{end}", text("Byte range", "字节范围"))
                }
                _ => text("Loading history", "正在加载历史").into(),
            };
            let role = if disconnected {
                if term.child_exited() {
                    text("Process exited", "原进程已退出")
                } else {
                    text("Disconnected", "连接已断开")
                }
            } else if controlling {
                text("Controlling", "已接管输入")
            } else {
                t(L10nKey::PaneReadOnlyObserver)
            };
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    header
                        .child(
                            Button::new("legacy-back")
                                .small()
                                .ghost()
                                .label(text("Sessions", "会话列表"))
                                .disabled(self.pending)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.terminal = None;
                                    this.refresh(window, cx);
                                })),
                        )
                        .child(div().text_sm().child(format!(
                            "{} %{pane} · {role} · {range}",
                            text("Legacy replay", "存量回放")
                        )))
                        .child(
                            Button::new("legacy-take-control")
                                .small()
                                .label(t(L10nKey::PaneTakeControl))
                                .disabled(disconnected || controlling || self.pending)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.take_control(window, cx)
                                    }),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(view.clone()),
                )
                .into_any_element()
        } else {
            let status = if self.pending {
                text("Checking for surviving terminals", "正在查找仍在运行的终端")
            } else if self.panes.is_empty() && self.error.is_none() {
                text("No surviving terminals", "没有仍在运行的存量终端")
            } else {
                text("Open a terminal as an observer", "以只读方式打开终端")
            };
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    header.child(status).child(
                        Button::new("legacy-refresh")
                            .small()
                            .label(text("Refresh", "刷新"))
                            .disabled(self.pending)
                            .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                    ),
                )
                .child(
                    div()
                        .id("legacy-list")
                        .overflow_y_scroll()
                        .min_h_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .p_4()
                        .children(self.panes.iter().map(|pane| {
                            let id = pane.pane_id;
                            let name = pane
                                .osc_title
                                .as_deref()
                                .filter(|title| !title.is_empty())
                                .unwrap_or(&pane.title);
                            Button::new(("legacy-terminal", id))
                                .label(format!("%{id}  {name}"))
                                .disabled(self.pending)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_terminal(id, false, window, cx)
                                }))
                        })),
                )
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children(
                self.error
                    .as_ref()
                    .map(|error| div().p_3().text_color(theme.danger).child(error.clone())),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}
