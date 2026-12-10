//! 设置页「toolbar」分组。

use lyrel_foundation::core::config::ToolbarVisibility;

use super::*;
use crate::ui::caffeine::CaffeineState;

type ToolbarSetting = (
    &'static str,
    L10nKey,
    fn(&ToolbarVisibility) -> bool,
    fn(&mut ToolbarVisibility, bool),
);

impl SettingsView {
    #[inline(never)]
    pub(super) fn render_sec_toolbar(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        use L10nKey::*;

        let tk = Tk::of(cx);
        let border = cx.theme().border;
        let entity_weak = cx.entity().downgrade();
        let show_row = |title: &str, desc: &str, modified: bool| -> bool {
            if only_modified && !modified {
                return false;
            }
            if query_lower.is_empty() {
                return true;
            }
            title.to_ascii_lowercase().contains(query_lower)
                || desc.to_ascii_lowercase().contains(query_lower)
        };

        let groups: [(L10nKey, &[ToolbarSetting]); 3] = [
            (
                ToolbarTitleBar,
                &[
                    ("tb-cpu", ToolbarCpu, |tb| tb.cpu, |tb, v| tb.cpu = v),
                    ("tb-ram", ToolbarRam, |tb| tb.ram, |tb, v| tb.ram = v),
                    ("tb-gpu", ToolbarGpu, |tb| tb.gpu, |tb, v| tb.gpu = v),
                ],
            ),
            (
                ToolbarStatusBar,
                &[
                    (
                        "tb-settings",
                        ToolbarSettingsEntry,
                        |tb| tb.settings,
                        |tb, v| tb.settings = v,
                    ),
                    ("tb-host", ToolbarHost, |tb| tb.host, |tb, v| tb.host = v),
                    ("tb-path", ToolbarPath, |tb| tb.path, |tb, v| tb.path = v),
                    ("tb-git", ToolbarGit, |tb| tb.git, |tb, v| tb.git = v),
                    (
                        "tb-running",
                        ToolbarRunning,
                        |tb| tb.running,
                        |tb, v| tb.running = v,
                    ),
                    (
                        "tb-caffeine",
                        StatusCaffeineTitle,
                        |tb| tb.caffeine,
                        |tb, v| tb.caffeine = v,
                    ),
                    (
                        "tb-clock",
                        ToolbarClock,
                        |tb| tb.clock,
                        |tb, v| tb.clock = v,
                    ),
                    (
                        "tb-notifications",
                        ToolbarNotifications,
                        |tb| tb.notifications,
                        |tb, v| tb.notifications = v,
                    ),
                ],
            ),
            (
                ToolbarRightSidebar,
                &[
                    (
                        "tb-p-info",
                        PanelInfoTitle,
                        |tb| tb.panel_info,
                        |tb, v| tb.panel_info = v,
                    ),
                    (
                        "tb-p-files",
                        PanelFilesTitle,
                        |tb| tb.panel_files,
                        |tb, v| tb.panel_files = v,
                    ),
                    (
                        "tb-p-scm",
                        PanelChangesTitle,
                        |tb| tb.panel_scm,
                        |tb, v| tb.panel_scm = v,
                    ),
                    (
                        "tb-p-gh",
                        PanelGitHubTitle,
                        |tb| tb.panel_github,
                        |tb, v| tb.panel_github = v,
                    ),
                    (
                        "tb-p-sess",
                        PanelSessionsTitle,
                        |tb| tb.panel_sessions,
                        |tb, v| tb.panel_sessions = v,
                    ),
                    (
                        "tb-p-mon",
                        PanelMonitorTitle,
                        |tb| tb.panel_monitor,
                        |tb, v| tb.panel_monitor = v,
                    ),
                    (
                        "tb-p-br",
                        PanelBrowserTitle,
                        |tb| tb.panel_browser,
                        |tb, v| tb.panel_browser = v,
                    ),
                ],
            ),
        ];

        let mut col = v_flex().w_full().gap(fs(16.));
        let mut rendered_groups = 0usize;

        for (group_title, items) in groups {
            let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
            for &(id, label_key, getter, setter) in items {
                let is_caffeine = label_key == StatusCaffeineTitle;
                let title = t(label_key);
                let desc = if is_caffeine {
                    t(ToolbarCaffeineDescription)
                } else {
                    ""
                };
                let checked = getter(&cfg.toolbar);
                let modified = checked != getter(&defaults.toolbar);
                if !show_row(title, desc, modified) {
                    continue;
                }
                let weak = entity_weak.clone();
                let control = ink_switch(id, checked, cx, move |window, cx| {
                    let next = !checked;
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| setter(&mut c.toolbar, next));
                    });
                    if is_caffeine && !next {
                        CaffeineState::init(cx);
                        cx.update_global::<CaffeineState, _>(|state, _| state.reset());
                    }
                });
                let row = h_flex()
                    .w_full()
                    .min_h(fs(30.))
                    .py(fs(4.))
                    .gap(fs(32.))
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(fs(2.))
                            .child(
                                div()
                                    .text_size(fs(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tk.fg)
                                    .child(title),
                            )
                            .when(!desc.is_empty(), |r| {
                                r.child(
                                    div()
                                        .text_size(fs(12.))
                                        .line_height(fs(17.))
                                        .text_color(tk.k5)
                                        .child(desc),
                                )
                            }),
                    )
                    .child(div().flex_none().child(control))
                    .into_any_element();
                rows.push(row);
            }

            if rows.is_empty() {
                continue;
            }
            if rendered_groups > 0 {
                col = col.child(div().border_t_1().border_color(border));
            }
            rendered_groups += 1;
            col = col.child(
                v_flex()
                    .w_full()
                    .child(kit::section_head(t(group_title), Option::None, &tk))
                    .children(rows),
            );
        }

        col.into_any_element()
    }
}
