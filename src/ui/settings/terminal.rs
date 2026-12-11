//! 设置页「terminal」分组。

use std::rc::Rc;

use lyrel_foundation::core::config::{LinkFileOpen, ShellConfig, WdStrategy};
use lyrel_ui_base::i18n::t_fmt;

use super::*;

const FIELD_W: f32 = kit::CONTROL_W;
const PATH_FIELD_W: f32 = 240.;
const SCROLLBACK_BUCKETS: [usize; 3] = [1_000, 10_000, 100_000];
const SCROLLBACK_LABELS: [&str; 3] = ["1,000", "10,000", "100,000"];

#[cfg(target_os = "macos")]
const LINK_MODIFIER_LABEL: &str = "⌘";
#[cfg(not(target_os = "macos"))]
const LINK_MODIFIER_LABEL: &str = "Ctrl";

/// This page's own state; add fields here instead of touching `SettingsView`.
#[derive(Default)]
pub(super) struct State {
    shell_program_input: Option<Entity<InputState>>,
    shell_args_input: Option<Entity<InputState>>,
    wd_path_input: Option<Entity<InputState>>,
    link_file_command_input: Option<Entity<InputState>>,
    _subs: Vec<Subscription>,
}

fn split_shell_args(input: &str) -> Result<Vec<String>, ()> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => match chars.clone().next() {
                Some(next @ ('"' | '\\')) => {
                    chars.next();
                    current.push(next);
                }
                _ => current.push('\\'),
            },
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(ch);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => {
                current.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(());
    }
    if started {
        words.push(current);
    }
    Ok(words)
}

fn join_shell_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote_shell_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_shell_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    {
        return arg.to_string();
    }
    if !arg.contains('\'') {
        return format!("'{arg}'");
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for c in arg.chars() {
        if c == '"' || c == '\\' {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

fn wd_path_saveable(path: &str) -> bool {
    let path = path.trim();
    path.is_empty() || std::path::Path::new(path).is_dir()
}

fn group_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn checked_text_field(
    input: &Entity<InputState>,
    width: f32,
    error: Option<String>,
    window: &Window,
    cx: &App,
) -> gpui_kit::AnyElement {
    let tk = Tk::of(cx);
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    let invalid = error.is_some();
    let field = kit::text_field(input, focused, invalid, &tk, cx).w(fs(width));
    match error {
        None => field.into_any_element(),
        Some(err) => v_flex()
            .items_end()
            .gap(fs(4.))
            .child(field)
            .child(div().text_size(fs(11.5)).text_color(tk.danger).child(err))
            .into_any_element(),
    }
}

fn gated_pref_row(
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    control: impl IntoElement,
    gated: bool,
    cx: &App,
) -> gpui_kit::AnyElement {
    let row = pref_row(title, desc, control, cx);
    if gated {
        div().w_full().opacity(0.55).child(row).into_any_element()
    } else {
        row
    }
}

impl SettingsView {
    fn ensure_terminal_inputs(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page_terminal.shell_program_input.is_some() {
            return;
        }
        let (shell_program, shell_args) = match &cfg.shell {
            Some(s) => (s.program.clone(), join_shell_args(&s.args)),
            None => (String::new(), String::new()),
        };
        let wd_path = cfg.working_directory.path.clone();
        let link_cmd = cfg.link_file_command.clone().unwrap_or_default();
        let platform_default = if cfg!(windows) {
            "PowerShell"
        } else {
            t(L10nKey::AppPlaceholderLoginShell)
        };

        let program_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(platform_default)
                .default_value(shell_program)
        });
        let args_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::AppPlaceholderNone))
                .default_value(shell_args)
        });
        let wd_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("/path/to/directory")
                .default_value(wd_path)
        });
        let link_cmd_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::AppPlaceholderOpenInDefaultApp))
                .default_value(link_cmd)
        });

        let sub_prog = cx.subscribe_in(&program_input, window, |this, _, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_terminal_shell(window, cx);
            }
        });
        let sub_args = cx.subscribe_in(&args_input, window, |this, _, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_terminal_shell(window, cx);
            }
        });
        let sub_wd = cx.subscribe_in(&wd_input, window, |this, _, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_terminal_wd_path(window, cx);
            }
        });
        let sub_link = cx.subscribe_in(&link_cmd_input, window, |this, _, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_terminal_link_file_command(window, cx);
            }
        });

        self.page_terminal.shell_program_input = Some(program_input);
        self.page_terminal.shell_args_input = Some(args_input);
        self.page_terminal.wd_path_input = Some(wd_input);
        self.page_terminal.link_file_command_input = Some(link_cmd_input);
        self.page_terminal._subs = vec![sub_prog, sub_args, sub_wd, sub_link];
    }

    fn commit_terminal_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prog_in) = self.page_terminal.shell_program_input.clone() else {
            return;
        };
        let Some(args_in) = self.page_terminal.shell_args_input.clone() else {
            return;
        };
        let program = prog_in.read(cx).value().trim().to_string();
        let raw_args = args_in.read(cx).value().to_string();
        let parsed_args = split_shell_args(&raw_args);
        if parsed_args.is_err() {
            cx.notify();
        }
        self.mutate_config(window, cx, |c| {
            let args = match parsed_args {
                Ok(a) => a,
                Err(()) => c.shell.as_ref().map(|s| s.args.clone()).unwrap_or_default(),
            };
            let next = if program.is_empty() {
                None
            } else {
                Some(ShellConfig { program, args })
            };
            if c.shell != next {
                c.shell = next;
            }
        });
    }

    fn commit_terminal_wd_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(wd_in) = self.page_terminal.wd_path_input.clone() else {
            return;
        };
        let path = wd_in.read(cx).value().trim().to_string();
        if !wd_path_saveable(&path) {
            cx.notify();
            return;
        }
        self.mutate_config(window, cx, |c| {
            if c.working_directory.path != path {
                c.working_directory.path = path;
            }
        });
    }

    fn commit_terminal_link_file_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cmd_in) = self.page_terminal.link_file_command_input.clone() else {
            return;
        };
        let raw = cmd_in.read(cx).value().trim().to_string();
        let next = (!raw.is_empty()).then_some(raw);
        self.mutate_config(window, cx, |c| {
            if c.link_file_command != next {
                c.link_file_command = next;
            }
        });
    }

    #[inline(never)]
    pub(super) fn render_sec_terminal(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        self.ensure_terminal_inputs(cfg, window, cx);

        let tk = Tk::of(cx);
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let is_zh_tm = current_language_code() == "zh-CN";
        let filtering = !query_lower.is_empty() || only_modified;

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

        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };

        let mut col = v_flex().w_full();
        let mut has_any_group = false;
        let push_group_head = |col: gpui_kit::Div,
                               has_any: &mut bool,
                               title: &str,
                               desc: Option<String>,
                               tk: &Tk|
         -> gpui_kit::Div {
            let head = kit::section_head(title, desc, tk);
            let out = if *has_any {
                col.child(div().mt(fs(40.)).child(head))
            } else {
                col.child(head)
            };
            *has_any = true;
            out
        };

        // ---- 1. 实时预览 ----
        if !filtering {
            let cursor_label = match cfg.cursor_style {
                CursorStyle::Block => t(L10nKey::CursorShapeBlock),
                CursorStyle::Bar => t(L10nKey::CursorShapeBar),
                CursorStyle::Underline => t(L10nKey::CursorShapeUnderline),
            };
            let blink_suffix = if cfg.cursor_blink {
                if is_zh_tm { "（闪烁）" } else { " (blink)" }
            } else {
                ""
            };
            let ligatures_on = cfg
                .font_features
                .as_ref()
                .and_then(|f| f.is_calt_enabled())
                .unwrap_or(false);
            let lig_label = if ligatures_on {
                if is_zh_tm {
                    "连字已开"
                } else {
                    "Ligatures on"
                }
            } else if is_zh_tm {
                "连字已关"
            } else {
                "Ligatures off"
            };
            let preview_meta = format!(
                "{} · {:.0} pt · {:.2}× · {} · {}{}",
                cfg.font_family,
                cfg.font_size,
                cfg.line_height,
                lig_label,
                cursor_label,
                blink_suffix
            );
            let live_preview = v_flex()
                .w_full()
                .p(fs(12.))
                .mt(fs(4.))
                .gap(fs(8.))
                .rounded(fs(10.))
                .bg(tk.k04)
                .border_1()
                .border_color(tk.k08)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .text_size(fs(11.5))
                        .text_color(tk.k5)
                        .child(t(L10nKey::SettingsTerminalPreviewTitle))
                        .child(preview_meta),
                )
                .child(
                    v_flex()
                        .w_full()
                        .p(fs(12.))
                        .gap(fs(4.))
                        .rounded(fs(8.))
                        .bg(theme.background)
                        .border_1()
                        .border_color(tk.k08)
                        .font_family(cfg.font_family.clone())
                        .text_size(px(cfg.font_size))
                        .child(
                            h_flex()
                                .gap(fs(6.))
                                .items_center()
                                .child(div().text_color(theme.info).child("~/lyrel"))
                                .child(div().text_color(theme.accent).child("main >"))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("cargo test \"你好\""),
                                )
                                .child(
                                    div().w(px(8.)).h(px(cfg.font_size + 2.0)).bg(theme.primary),
                                ),
                        )
                        .child(
                            div()
                                .text_color(theme.foreground)
                                .child("fn check(a != b && x >= 0) => ok === true // 中英文混排"),
                        )
                        .child(
                            h_flex()
                                .gap(fs(12.))
                                .items_center()
                                .child(div().text_color(theme.success).child("✓ 42 passed"))
                                .child(div().text_color(theme.danger).child("✗ 0 failed"))
                                .child(div().text_color(theme.muted_foreground).child("0.42s")),
                        ),
                );
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsTerminalPreviewTitle),
                Some(t(L10nKey::SettingsTerminalPreviewDesc).to_string()),
                &tk,
            );
            col = col.child(live_preview);
        }

        // ---- 2. Shell ----
        let program_input = self.page_terminal.shell_program_input.clone().unwrap();
        let args_input = self.page_terminal.shell_args_input.clone().unwrap();
        let wd_path_input = self.page_terminal.wd_path_input.clone().unwrap();

        let platform_default = if cfg!(windows) {
            "PowerShell"
        } else {
            t(L10nKey::SettingsShellDefaultLoginShell)
        };
        let platform_default_item: SharedString = if cfg!(windows) {
            "PowerShell".into()
        } else {
            t(L10nKey::AppPlaceholderLoginShell).into()
        };

        let mut shell_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_row(
            t(L10nKey::SettingsProgram),
            t(L10nKey::SettingsProgramDesc),
            cfg.shell.as_ref().map(|s| s.program.as_str())
                != defaults.shell.as_ref().map(|s| s.program.as_str()),
        ) {
            let detected_shells: Vec<_> = lyrel_foundation::core::shells::detect_shells();
            let current_program = program_input.read(cx).value().trim().to_string();
            let menu_id: SharedString = "shell-program-detected".into();
            let menu_open = self.open_menu.as_deref() == Some(menu_id.as_ref());
            let focused = program_input.read(cx).focus_handle(cx).is_focused(window);

            let picker = (!detected_shells.is_empty()).then(|| {
                let toggle_id = menu_id.clone();
                div()
                    .id("shell-program-detected-trigger")
                    .flex_shrink_0()
                    .ml(fs(4.))
                    .mr(fs(-7.))
                    .size(fs(18.))
                    .rounded(fs(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(tk.k05))
                    .when(menu_open, |d| d.bg(tk.k05))
                    .child(kit::chevron_down(&tk))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_menu = if this.open_menu.as_deref() == Some(toggle_id.as_ref()) {
                            None
                        } else {
                            Some(toggle_id.clone())
                        };
                        cx.notify();
                    }))
            });

            let panel = menu_open.then(|| {
                let mut menu = kit::menu_panel(&tk)
                    .id("shell-program-detected-menu")
                    .min_w(fs(FIELD_W))
                    .max_h(fs(320.))
                    .overflow_y_scroll();
                let prog_in_def = program_input.clone();
                menu = menu.child(
                    kit::menu_row("shell-prog-opt-default", false, &tk)
                        .aria_label(platform_default_item.clone())
                        .child(kit::check_mark(current_program.is_empty(), &tk))
                        .child(platform_default_item.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_menu = None;
                            prog_in_def.update(cx, |s, cx| s.set_value("", window, cx));
                            this.commit_terminal_shell(window, cx);
                        })),
                );
                if !detected_shells.is_empty() {
                    menu = menu.child(kit::menu_separator(&tk));
                }
                for (ix, sh) in detected_shells.iter().enumerate() {
                    let prog_in = program_input.clone();
                    let prog_val = sh.program.clone();
                    let checked = current_program == sh.program;
                    menu = menu.child(
                        kit::menu_row(
                            SharedString::from(format!("shell-prog-opt-{ix}")),
                            false,
                            &tk,
                        )
                        .aria_label(sh.label.clone())
                        .child(kit::check_mark(checked, &tk))
                        .child(sh.label.clone())
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_menu = None;
                                prog_in
                                    .update(cx, |s, cx| s.set_value(prog_val.clone(), window, cx));
                                this.commit_terminal_shell(window, cx);
                            },
                        )),
                    );
                }
                kit::popover_below(true, 4., menu)
            });

            let program_control = div()
                .relative()
                .child(
                    kit::text_field(&program_input, focused, false, &tk, cx)
                        .w(fs(FIELD_W))
                        .children(picker),
                )
                .children(panel)
                .into_any_element();

            shell_rows.push(pref_row(
                t(L10nKey::SettingsProgram),
                t(L10nKey::SettingsProgramDesc),
                program_control,
                cx,
            ));
        }

        if show_row(
            t(L10nKey::SettingsArguments),
            t(L10nKey::SettingsArgumentsDesc),
            cfg.shell.as_ref().map(|s| &s.args) != defaults.shell.as_ref().map(|s| &s.args),
        ) {
            let args_value = args_input.read(cx).value().to_string();
            let args_error = split_shell_args(&args_value)
                .is_err()
                .then(|| t(L10nKey::SettingsArgumentsInvalid).to_string());
            let args_control = checked_text_field(&args_input, FIELD_W, args_error, window, cx);
            shell_rows.push(pref_row(
                t(L10nKey::SettingsArguments),
                t(L10nKey::SettingsArgumentsDesc),
                args_control,
                cx,
            ));
        }

        let wd_strategy = cfg.working_directory.strategy;
        if show_row(
            t(L10nKey::SettingsStartIn),
            t(L10nKey::SettingsStartInDesc),
            wd_strategy != defaults.working_directory.strategy,
        ) {
            let wd_label = match wd_strategy {
                WdStrategy::Inherit => t(L10nKey::SettingsWdInherit),
                WdStrategy::Home => t(L10nKey::SettingsWdHome),
                WdStrategy::Custom => t(L10nKey::SettingsWdCustom),
            };
            let wd_items = [
                (WdStrategy::Inherit, L10nKey::SettingsWdInherit),
                (WdStrategy::Home, L10nKey::SettingsWdHome),
                (WdStrategy::Custom, L10nKey::SettingsWdCustom),
            ]
            .into_iter()
            .map(|(strategy, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(key), wd_strategy == strategy, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| {
                            c.working_directory.strategy = strategy;
                        });
                    });
                })
            })
            .collect();
            let wd_ctrl = self.dropdown("term-wd-strategy", wd_label, wd_items, cx);
            shell_rows.push(pref_row(
                t(L10nKey::SettingsStartIn),
                t(L10nKey::SettingsStartInDesc),
                wd_ctrl,
                cx,
            ));
        }

        if wd_strategy == WdStrategy::Custom
            && show_row(
                t(L10nKey::SettingsCustomPath),
                t(L10nKey::SettingsCustomPathDesc),
                cfg.working_directory.path != defaults.working_directory.path,
            )
        {
            let value = wd_path_input.read(cx).value().to_string();
            let error =
                (!wd_path_saveable(&value)).then(|| t(L10nKey::SettingsWdPathInvalid).to_string());
            let ctrl = checked_text_field(&wd_path_input, PATH_FIELD_W, error, window, cx);
            shell_rows.push(pref_row(
                t(L10nKey::SettingsCustomPath),
                t(L10nKey::SettingsCustomPathDesc),
                ctrl,
                cx,
            ));
        }

        if !shell_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsShell),
                Some(t_fmt(
                    L10nKey::SettingsShellIntro,
                    &[("default", platform_default)],
                )),
                &tk,
            );
            for row in shell_rows {
                col = col.child(row);
            }
            if !filtering {
                col = col.child(
                    div()
                        .pt(fs(4.))
                        .text_size(fs(12.))
                        .line_height(fs(17.))
                        .text_color(tk.k6)
                        .child(t(L10nKey::SettingsShellFooter)),
                );
            }
        }

        // ---- 3. 提示符与命令历史 ----
        let prompt_editor = cfg.prompt_editor;
        let gated_desc = |key: L10nKey| -> String {
            if prompt_editor {
                t(key).to_string()
            } else {
                format!("{} {}", t(key), t(L10nKey::SettingsNeedsPromptEditor))
            }
        };
        let mut prompt_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_row(
            t(L10nKey::SettingsPromptEditor),
            t(L10nKey::SettingsPromptEditorDesc),
            cfg.prompt_editor != defaults.prompt_editor,
        ) {
            prompt_rows.push(pref_row(
                t(L10nKey::SettingsPromptEditor),
                t(L10nKey::SettingsPromptEditorDesc),
                toggle_cfg(
                    "term-prompt-editor",
                    cfg.prompt_editor,
                    |c, v| c.prompt_editor = v,
                    cx,
                ),
                cx,
            ));
        }
        let tab_desc = gated_desc(L10nKey::SettingsTabCompletionDesc);
        if show_row(
            t(L10nKey::SettingsTabCompletion),
            &tab_desc,
            cfg.tab_completion != defaults.tab_completion,
        ) {
            let weak = entity_weak.clone();
            let cur = cfg.tab_completion;
            let sw = kit::switch("term-tab-comp")
                .checked(cur)
                .disabled(!prompt_editor)
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.tab_completion = !cur);
                    });
                });
            prompt_rows.push(gated_pref_row(
                t(L10nKey::SettingsTabCompletion),
                tab_desc,
                sw,
                !prompt_editor,
                cx,
            ));
        }
        let hist_desc = gated_desc(L10nKey::SettingsHistorySearchDesc);
        if show_row(
            t(L10nKey::SettingsHistorySearch),
            &hist_desc,
            cfg.history_search != defaults.history_search,
        ) {
            let weak = entity_weak.clone();
            let cur = cfg.history_search;
            let sw = kit::switch("settings-history-search")
                .checked(cur)
                .disabled(!prompt_editor)
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.history_search = !cur);
                    });
                });
            prompt_rows.push(gated_pref_row(
                t(L10nKey::SettingsHistorySearch),
                hist_desc,
                sw,
                !prompt_editor,
                cx,
            ));
        }
        if show_row(
            t(L10nKey::SettingsPerPaneHistory),
            t(L10nKey::SettingsPerPaneHistoryDescription),
            cfg.per_pane_history != defaults.per_pane_history,
        ) {
            prompt_rows.push(pref_row(
                t(L10nKey::SettingsPerPaneHistory),
                t(L10nKey::SettingsPerPaneHistoryDescription),
                toggle_cfg(
                    "term-per-pane-history",
                    cfg.per_pane_history,
                    |c, v| c.per_pane_history = v,
                    cx,
                ),
                cx,
            ));
        }
        let tsp_title = if is_zh_tm {
            "原生程序表面 (TSP)"
        } else {
            "Native Program Surfaces (TSP)"
        };
        let tsp_desc = if is_zh_tm {
            "允许支持 TSP 协议的程序（如 omp）使用原生界面渲染；关闭后程序将回退为普通终端 ANSI 输出。"
        } else {
            "Render TSP-capable programs (such as omp) with native surfaces. When off, programs fall back to plain ANSI output."
        };
        if show_row(tsp_title, tsp_desc, cfg.tsp_enabled != defaults.tsp_enabled) {
            prompt_rows.push(pref_row(
                tsp_title,
                tsp_desc,
                toggle_cfg(
                    "term-tsp-enabled",
                    cfg.tsp_enabled,
                    |c, v| c.tsp_enabled = v,
                    cx,
                ),
                cx,
            ));
        }
        if !prompt_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsPrompt),
                Some(t(L10nKey::SettingsPromptIntro).to_string()),
                &tk,
            );
            for row in prompt_rows {
                col = col.child(row);
            }
        }

        // ---- 4. 滚动 ----
        let mut scroll_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_row(
            t(L10nKey::SettingsScrollback),
            t(L10nKey::SettingsScrollbackDesc),
            cfg.scrollback_limit != defaults.scrollback_limit,
        ) {
            let scrollback_label = SCROLLBACK_BUCKETS
                .iter()
                .position(|&b| b == cfg.scrollback_limit)
                .map(|ix| SCROLLBACK_LABELS[ix].to_string())
                .unwrap_or_else(|| group_thousands(cfg.scrollback_limit));
            let mut sb_items: Vec<DropdownItem> = SCROLLBACK_BUCKETS
                .iter()
                .zip(SCROLLBACK_LABELS.iter())
                .map(|(&lines, &label)| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(label, cfg.scrollback_limit == lines, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.scrollback_limit = lines);
                        });
                    })
                })
                .collect();
            if !SCROLLBACK_BUCKETS.contains(&cfg.scrollback_limit) {
                let cur = cfg.scrollback_limit;
                let custom_lbl = if is_zh_tm {
                    format!("自定义 ({})", group_thousands(cur))
                } else {
                    format!("Custom ({})", group_thousands(cur))
                };
                sb_items.push(DropdownItem::new(custom_lbl, true, |_, _| {}));
            }
            let sb_ctrl = self.dropdown("settings-scrollback", scrollback_label, sb_items, cx);
            scroll_rows.push(pref_row(
                t(L10nKey::SettingsScrollback),
                t(L10nKey::SettingsScrollbackDesc),
                sb_ctrl,
                cx,
            ));
        }

        // Next 独有项：落盘冷历史与终端休眠（保留，兼容单测）
        let disk_hist_title = if is_zh_tm {
            "落盘冷历史与终端休眠"
        } else {
            "Cold Disk History"
        };
        let disk_hist_desc = if is_zh_tm {
            "加密保存终端回滚历史分页并支持低内存窗格休眠（Next Runtime）。"
        } else {
            "Persist encrypted recoverable terminal scrollback pages on disk."
        };
        if show_row(
            disk_hist_title,
            disk_hist_desc,
            cfg.disk_history != defaults.disk_history,
        ) {
            scroll_rows.push(pref_row(
                disk_hist_title,
                disk_hist_desc,
                toggle_cfg(
                    "settings-disk-history",
                    cfg.disk_history,
                    |c, v| c.disk_history = v,
                    cx,
                ),
                cx,
            ));
        }

        if show_row(
            t(L10nKey::SettingsScrollSpeed),
            t(L10nKey::SettingsScrollSpeedDesc),
            (cfg.mouse_scroll_multiplier - defaults.mouse_scroll_multiplier).abs() > 0.001,
        ) {
            const MIN: f32 = 0.5;
            const MAX: f32 = 5.0;
            const STEP: f32 = 0.25;
            let scroll_mult = cfg.mouse_scroll_multiplier.clamp(MIN, MAX);
            let set_weak = entity_weak.clone();
            let rel_weak = entity_weak.clone();
            let scroll_slider = kit::slider(
                "term-scroll-speed",
                (scroll_mult - MIN) / (MAX - MIN),
                format!("{scroll_mult:.2}×"),
                &tk,
                Rc::new(move |f, _window, cx| {
                    let v = (((MIN + f * (MAX - MIN)) / STEP).round() * STEP).clamp(MIN, MAX);
                    if cx.has_global::<Config>() {
                        cx.update_global::<Config, _>(|c, _| c.mouse_scroll_multiplier = v);
                    }
                    let _ = set_weak.update(cx, |_, cx| cx.notify());
                }),
                Rc::new(move |window, cx| {
                    let _ = rel_weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |_| {});
                    });
                }),
            );
            scroll_rows.push(pref_row(
                t(L10nKey::SettingsScrollSpeed),
                t(L10nKey::SettingsScrollSpeedDesc),
                scroll_slider,
                cx,
            ));
        }

        if show_row(
            t(L10nKey::SettingsSmoothScroll),
            t(L10nKey::SettingsSmoothScrollDesc),
            cfg.smooth_scroll != defaults.smooth_scroll,
        ) {
            scroll_rows.push(pref_row(
                t(L10nKey::SettingsSmoothScroll),
                t(L10nKey::SettingsSmoothScrollDesc),
                toggle_cfg(
                    "term-smooth-scroll",
                    cfg.smooth_scroll,
                    |c, v| c.smooth_scroll = v,
                    cx,
                ),
                cx,
            ));
        }

        if !scroll_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsScrolling),
                None,
                &tk,
            );
            for row in scroll_rows {
                col = col.child(row);
            }
        }

        // ---- 5. 铃声 ----
        if show_row(
            t(L10nKey::SettingsTerminalBell),
            t(L10nKey::SettingsTerminalBellDesc),
            cfg.bell != defaults.bell,
        ) {
            let bell_label = match cfg.bell {
                BellMode::None => t(L10nKey::SettingsBellModeOff),
                BellMode::Visual => t(L10nKey::SettingsBellModeVisual),
                BellMode::Audible => t(L10nKey::SettingsBellModeAudible),
                BellMode::Both => t(L10nKey::SettingsBellModeBoth),
            };
            let bell_items = [
                (BellMode::None, L10nKey::SettingsBellModeOff),
                (BellMode::Visual, L10nKey::SettingsBellModeVisual),
                (BellMode::Audible, L10nKey::SettingsBellModeAudible),
                (BellMode::Both, L10nKey::SettingsBellModeBoth),
            ]
            .into_iter()
            .map(|(mode, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(key), cfg.bell == mode, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.bell = mode);
                    });
                })
            })
            .collect();
            let bell_ctrl = self.dropdown("settings-bell", bell_label, bell_items, cx);
            col = push_group_head(col, &mut has_any_group, t(L10nKey::SettingsBell), None, &tk);
            col = col.child(pref_row(
                t(L10nKey::SettingsTerminalBell),
                t(L10nKey::SettingsTerminalBellDesc),
                bell_ctrl,
                cx,
            ));
        }

        // ---- 6. 链接 ----
        let mut link_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        let detect_url_desc = t_fmt(
            L10nKey::SettingsDetectUrlsDesc,
            &[("modifier", LINK_MODIFIER_LABEL)],
        );
        if show_row(
            t(L10nKey::DetectUrls),
            &detect_url_desc,
            cfg.link_url != defaults.link_url,
        ) {
            link_rows.push(pref_row(
                t(L10nKey::DetectUrls),
                detect_url_desc,
                toggle_cfg("term-link-url", cfg.link_url, |c, v| c.link_url = v, cx),
                cx,
            ));
        }

        if show_row(
            t(L10nKey::SettingsExternalLinkPolicy),
            t(L10nKey::SettingsExternalLinkPolicyDesc),
            cfg.external_link_policy != defaults.external_link_policy,
        ) {
            let ext_label = match cfg.external_link_policy {
                ExternalLinkPolicy::AskFirst => t(L10nKey::SettingsExternalLinkPolicyAskFirst),
                ExternalLinkPolicy::Always => t(L10nKey::SettingsExternalLinkPolicyAlways),
                ExternalLinkPolicy::Never => t(L10nKey::SettingsExternalLinkPolicyNever),
            };
            let ext_items = [
                (
                    ExternalLinkPolicy::AskFirst,
                    L10nKey::SettingsExternalLinkPolicyAskFirst,
                ),
                (
                    ExternalLinkPolicy::Always,
                    L10nKey::SettingsExternalLinkPolicyAlways,
                ),
                (
                    ExternalLinkPolicy::Never,
                    L10nKey::SettingsExternalLinkPolicyNever,
                ),
            ]
            .into_iter()
            .map(|(policy, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(
                    t(key),
                    cfg.external_link_policy == policy,
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.external_link_policy = policy);
                        });
                    },
                )
            })
            .collect();
            let ext_ctrl = self.dropdown("term-ext-link", ext_label, ext_items, cx);
            link_rows.push(pref_row(
                t(L10nKey::SettingsExternalLinkPolicy),
                t(L10nKey::SettingsExternalLinkPolicyDesc),
                ext_ctrl,
                cx,
            ));
        }

        if show_row(
            t(L10nKey::ForwardSshLoopbackLinks),
            t(L10nKey::SettingsForwardSshLoopbackLinksDesc),
            cfg.ssh_loopback_forward != defaults.ssh_loopback_forward,
        ) {
            link_rows.push(pref_row(
                t(L10nKey::ForwardSshLoopbackLinks),
                t(L10nKey::SettingsForwardSshLoopbackLinksDesc),
                toggle_cfg(
                    "term-ssh-loopback",
                    cfg.ssh_loopback_forward,
                    |c, v| c.ssh_loopback_forward = v,
                    cx,
                ),
                cx,
            ));
        }

        let file_open_mode = cfg.file_open_mode();
        let file_open_desc = t_fmt(
            L10nKey::SettingsOpenFilesModeDesc,
            &[("modifier", LINK_MODIFIER_LABEL)],
        );
        if show_row(
            t(L10nKey::OpenFilesWith),
            &file_open_desc,
            file_open_mode != defaults.file_open_mode(),
        ) {
            let file_open_label = match file_open_mode {
                LinkFileOpen::Internal => t(L10nKey::SettingsOpenFilesInternal),
                LinkFileOpen::System => t(L10nKey::SettingsOpenFilesSystem),
                LinkFileOpen::Command => t(L10nKey::SettingsOpenFilesCommand),
            };
            let file_open_items = [
                (LinkFileOpen::Internal, L10nKey::SettingsOpenFilesInternal),
                (LinkFileOpen::System, L10nKey::SettingsOpenFilesSystem),
                (LinkFileOpen::Command, L10nKey::SettingsOpenFilesCommand),
            ]
            .into_iter()
            .map(|(mode, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(key), file_open_mode == mode, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.link_file_open = Some(mode));
                    });
                })
            })
            .collect();
            let file_open_ctrl =
                self.dropdown("term-link-file-open", file_open_label, file_open_items, cx);
            link_rows.push(pref_row(
                t(L10nKey::OpenFilesWith),
                file_open_desc,
                file_open_ctrl,
                cx,
            ));
        }

        if file_open_mode == LinkFileOpen::Command {
            let link_cmd_input = self.page_terminal.link_file_command_input.clone().unwrap();
            let cmd_desc = t_fmt(
                L10nKey::SettingsOpenFilesWithDesc,
                &[
                    ("modifier", LINK_MODIFIER_LABEL),
                    ("path", "{path}"),
                    ("line", "{line}"),
                    ("column", "{column}"),
                ],
            );
            if show_row(
                t(L10nKey::SettingsOpenFilesCommand),
                &cmd_desc,
                cfg.link_file_command != defaults.link_file_command,
            ) {
                let ctrl = checked_text_field(&link_cmd_input, PATH_FIELD_W, None, window, cx);
                link_rows.push(pref_row(
                    t(L10nKey::SettingsOpenFilesCommand),
                    cmd_desc,
                    ctrl,
                    cx,
                ));
            }
        }

        if !link_rows.is_empty() {
            col = push_group_head(
                col,
                &mut has_any_group,
                t(L10nKey::SettingsLinks),
                None,
                &tk,
            );
            for row in link_rows {
                col = col.child(row);
            }
        }

        col.into_any_element()
    }
}
