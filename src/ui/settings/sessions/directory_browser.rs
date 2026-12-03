//! 设置 → 会话：SSH 主机的只读目录浏览器。本机挑目录走系统文件夹选择
//! 器（`Platform::prompt_for_paths`，OS 原生对话框）；SSH 主机复用共享的
//! [`RemoteDirectoryBrowser`]，按 Host 契约在所属主机上执行 `read_dir`。

use super::*;
use crate::ui::remote_dir_browser::{
    RemoteDirBrowserCallbacks, RemoteDirectoryBrowser, render_remote_directory_overlay,
};
use std::rc::Rc;

pub(crate) type SessionDirectoryBrowser = RemoteDirectoryBrowser;

impl SettingsWindow {
    /// 「选择目录」入口：本机弹系统文件夹选择器；SSH 主机打开只读浏
    /// 览器，从该主机发布过的 home 开始（拿不到 home 就从根开始，列不
    /// 列得动由那台主机回答）。
    pub(crate) fn choose_sessions_directory(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.active_settings() else {
            return;
        };
        let host = settings.sessions.host;
        if host.is_local() {
            let generation = settings.sessions.generation;
            let session = settings.navigation.session();
            let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(t(L10nKey::PanelSessionsChooseDirectory).into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                // 系统对话框开着的时候用户可能已经切了主机：落地时重新
                // 校验作用域，本地路径只落到还是本机的作用域上。
                if let Ok(Ok(Some(mut paths))) = rx.await
                    && let Some(directory) = paths.pop()
                {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if let Some(settings) = this.active_settings_mut().filter(|s| {
                            s.navigation.accepts(session)
                                && s.sessions.generation == generation
                                && s.sessions.host == host
                        }) {
                            settings.sessions.set_directory(Some(directory));
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
            return;
        }
        let Some(connection) = HostRegistry::lookup(cx, host).filter(|host| host.is_connected())
        else {
            return;
        };
        let home = crate::ui::desktop_lookups::home_for_host(cx, host);
        let start = home.clone().unwrap_or_else(|| PathBuf::from("/"));
        let focus = cx.focus_handle();
        if let Some(settings) = self.active_settings_mut() {
            settings.sessions.directory_browser_seq += 1;
            let token = settings.sessions.directory_browser_seq;
            settings.sessions.directory_browser = Some(RemoteDirectoryBrowser::new(
                host,
                connection,
                start.clone(),
                home,
                token,
                focus.clone(),
                window.focused(cx),
            ));
        }
        window.focus(&focus, cx);
        cx.notify();
        self.browse_sessions_directory(start, window, cx);
    }

    /// 在浏览器里列出 `target`（在所属主机的线程池上执行，落地校验旅
    /// 程令牌）。每次导航先换新令牌，再发请求。
    fn browse_sessions_directory(
        &mut self,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.active_settings_mut() else {
            return;
        };
        let Some(browser) = settings.sessions.directory_browser.as_mut() else {
            return;
        };
        settings.sessions.directory_browser_seq += 1;
        let token = settings.sessions.directory_browser_seq;
        browser.begin_navigation(target.clone(), token);
        let session = settings.navigation.session();
        let host = browser.host;
        let owner = browser.connection.clone();
        HostOps::run_in(
            owner.clone(),
            window,
            cx,
            move |host| host.read_dir(&target, None),
            move |this, result, _window, cx| {
                this.sessions_directory_landed(session, token, host, owner, result, cx);
            },
        );
    }

    /// 列目录落地：设置会话、当前主机、连接身份、旅程令牌全部对得上
    /// 才写回浏览器；对不上的答案是旧旅程的，丢弃。
    pub(crate) fn sessions_directory_landed(
        &mut self,
        session: gpui_kit::EntityId,
        token: u64,
        host: HostId,
        connection: lyrel_ui_base::host_ops::SharedHost,
        result: std::io::Result<Vec<lyrel_core::host::Entry>>,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.active_settings_mut() else {
            return;
        };
        if !settings.navigation.accepts(session) || settings.sessions.host != host {
            return;
        }
        let Some(browser) = settings.sessions.directory_browser.as_mut() else {
            return;
        };
        if browser.apply_listing(token, host, &connection, result) {
            cx.notify();
        }
    }

    /// Escape / 取消：丢掉浏览器。进行中的列目录会因令牌对不上而丢弃，
    /// 焦点还给打开弹层的那个控件。
    pub(crate) fn cancel_sessions_directory(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let return_focus = self
            .active_settings_mut()
            .and_then(|settings| settings.sessions.directory_browser.take())
            .and_then(|browser| browser.return_focus);
        if let Some(handle) = return_focus {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// 选定当前目录作为筛选，并关掉浏览器。选定前重新校验这台主机还
    /// 连着、还是原来那个连接 —— 重连过的主机不再替旧浏览的答案背书。
    pub(crate) fn confirm_sessions_directory(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.active_settings_mut() else {
            return;
        };
        let Some(browser) = settings.sessions.directory_browser.as_ref() else {
            return;
        };
        if !browser.ready() {
            return;
        }
        let directory = browser.current.clone();
        if !browser.is_connection_live(cx) {
            settings.sessions.directory_browser = None;
            cx.notify();
            return;
        }
        let return_focus = settings
            .sessions
            .directory_browser
            .take()
            .and_then(|browser| browser.return_focus);
        settings.sessions.set_directory(Some(directory));
        if let Some(handle) = return_focus {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// 目录浏览弹层：复用共享的 [`render_remote_directory_overlay`]。
    pub(crate) fn render_sessions_directory_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let settings = self.active_settings()?;
        let browser = settings.sessions.directory_browser.as_ref()?;
        let title = t(L10nKey::PanelSessionsChooseDirectory);
        Some(render_remote_directory_overlay(
            browser,
            "sessions-directory",
            title,
            title,
            RemoteDirBrowserCallbacks {
                on_browse: Rc::new(|this: &mut Self, target, window, cx| {
                    this.browse_sessions_directory(target, window, cx);
                }),
                on_select_file: None,
                on_step: Some(Rc::new(|this: &mut Self, forward, _window, cx| {
                    if let Some(browser) = this
                        .active_settings_mut()
                        .and_then(|s| s.sessions.directory_browser.as_mut())
                    {
                        browser.step_selection(forward);
                        cx.notify();
                    }
                })),
                on_cancel: Rc::new(|this: &mut Self, window, cx| {
                    this.cancel_sessions_directory(window, cx);
                }),
                on_confirm: Rc::new(|this: &mut Self, window, cx| {
                    this.confirm_sessions_directory(window, cx);
                }),
                secondary_action: None,
            },
            cx,
        ))
    }
}
