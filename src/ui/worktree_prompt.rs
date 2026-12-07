use crate::ui::notification_history::NotificationWindowExt as _;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AnyElement, Context, Div, Entity, PromptLevel, Subscription, Window, div, prelude::*, px, rems,
};

use crate::core::cli_agent::CLIAgent;
use crate::core::worktree::{NewWorktree, WorktreeDefaults, WorktreeRequest, setup};
use crate::ui::app::LyrelApp;
use crate::ui::dialog::{self, Tone};
use crate::ui::right_panel::META_MONO;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

pub(crate) struct WorktreePrompt {
    host: lyrel_ui_base::host_ops::SharedHost,
    cwd: std::path::PathBuf,
    /// The route of the pane that asked for the worktree: `None` pins the
    /// launch to the local daemon even inside a remote workspace window.
    source_workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
    dir: std::path::PathBuf,
    name: Entity<InputState>,
    branch: Entity<InputState>,
    base: Entity<InputState>,
    task: Entity<InputState>,
    agents: Vec<CLIAgent>,
    /// Which of `agents` the first pane starts; `None` is a plain shell.
    agent: Option<usize>,
    /// The Start dropdown is open.
    agent_menu: bool,
    has_setup: bool,
    setup_hint: Option<&'static str>,
    busy: bool,
    _subs: Vec<Subscription>,
}

/// What the new worktree's first pane was asked to start.
struct Start {
    agent_line: Option<String>,
    shell_program: String,
}

/// A created worktree, and the setup script its checkout carries.
struct Created {
    wt: NewWorktree,
    setup: Option<(setup::Setup, Vec<(&'static str, String)>)>,
}

pub(super) fn same_worktree_host(
    host: &lyrel_ui_base::host_ops::SharedHost,
    cx: &gpui_kit::App,
) -> bool {
    lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host.id())
        .is_some_and(|current| std::sync::Arc::ptr_eq(host, &current))
}

fn notify_checkout_created(wt: &NewWorktree, window: &mut Window, cx: &mut gpui_kit::App) {
    window.notify_app(
        t_fmt(
            L10nKey::WorktreeCreatedWithoutTab,
            &[("path", &wt.path.display().to_string())],
        ),
        cx,
    );
}

impl LyrelApp {
    pub(crate) fn open_worktree_prompt(
        &mut self,
        host: lyrel_ui_base::host_ops::SharedHost,
        cwd: std::path::PathBuf,
        source_workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        defaults: WorktreeDefaults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // All three open on a suggestion, which is a value to accept or type
        // over — not a prefix. `default_value` parked the caret in front of it,
        // so naming a worktree "login" over the suggested "feature" produced
        // "loginfeature".
        let prefill = crate::legacy_terminal::prefill::filled_box;
        let name = prefill(defaults.name.clone(), window, cx);
        let branch = prefill(defaults.name, window, cx);
        let base = prefill(defaults.base, window, cx);
        let task = cx.new(|cx| InputState::new(window, cx));
        name.update(cx, |state, cx| state.focus(window, cx));
        let subs = [&name, &branch, &base, &task]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(
                    input,
                    window,
                    |this, _, ev: &InputEvent, window, cx| match ev {
                        InputEvent::PressEnter { .. } => this.submit_worktree_prompt(window, cx),
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    },
                )
            })
            .collect();
        let agents = self.offered_agents(cx);
        // A worktree is usually for a task, so it opens on the agent last
        // used; Shell is one pick away.
        let agent =
            crate::ui::agent_launch::most_recent(&agents, &cx.global::<Config>().agent_frecency)
                .and_then(|a| agents.iter().position(|x| *x == a));
        self.worktree_prompt = Some(WorktreePrompt {
            host,
            cwd,
            source_workspace,
            dir: defaults.dir,
            name,
            branch,
            base,
            task,
            agents,
            agent,
            agent_menu: false,
            has_setup: defaults.has_setup,
            setup_hint: defaults.setup_hint,
            busy: false,
            _subs: subs,
        });
        cx.notify();
    }

    fn cancel_worktree_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.worktree_prompt.take().is_some() {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn submit_worktree_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.worktree_prompt.as_ref() else {
            return;
        };
        if p.busy {
            return;
        }
        let name = p.name.read(cx).value().trim().to_string();
        let branch = p.branch.read(cx).value().trim().to_string();
        let base = p.base.read(cx).value().trim().to_string();
        let (name, branch) = match (name.is_empty(), branch.is_empty()) {
            (true, true) => {
                window.notify_app(t(L10nKey::WorktreePromptNeedsName), cx);
                return;
            }
            (true, false) => (branch.clone(), branch),
            (false, true) => (name.clone(), name),
            (false, false) => (name, branch),
        };
        let req = WorktreeRequest {
            name,
            branch,
            base: if base.is_empty() {
                "HEAD".to_string()
            } else {
                base
            },
        };
        let agent = p.agent.map(|i| p.agents[i]);
        let task = p.task.read(cx).value().to_string();
        let overrides = cx.global::<Config>().agent_launch.clone();
        let owner = self.workspace;
        let prompt = p.name.entity_id();
        let p = self.worktree_prompt.as_mut().expect("checked above");
        p.busy = true;
        let (host, cwd, source_workspace) =
            (p.host.clone(), p.cwd.clone(), p.source_workspace.clone());
        let host_id = host.id();
        let requested_host = host.clone();
        // The pane the request was born on may be gone, or the window
        // re-bound, while the prompt sat open; refuse to create and launch
        // on a route that no longer answers for this window.
        if !self.worktree_launch_route_current(source_workspace.as_ref(), host_id, cx)
            || !same_worktree_host(&requested_host, cx)
        {
            let reason = t(L10nKey::WorktreeRouteChanged);
            if let Some(p) = self.worktree_prompt.as_mut() {
                p.busy = false;
            }
            window.notify_app(
                lyrel_ui_base::host_ops::failure(
                    t_fmt(L10nKey::AppNewWorktreeFailed, &[("error", reason)]),
                    &reason,
                ),
                cx,
            );
            return;
        }
        cx.notify();
        lyrel_ui_base::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |h| {
                let inventory = h.shells().map_err(|error| error.to_string())?;
                let shell_program = inventory
                    .shells
                    .iter()
                    .find(|shell| shell.label == inventory.default_name)
                    .map_or_else(
                        || inventory.default_name.clone(),
                        |shell| shell.program.clone(),
                    );
                if shell_program.trim().is_empty() {
                    return Err("the selected Host did not report its default shell".to_string());
                }
                let agent_line = agent
                    .map(|agent| setup::agent_line(agent, &task, &overrides, &shell_program))
                    .transpose()
                    .map_err(str::to_string)?;
                let start = Start {
                    agent_line,
                    shell_program,
                };
                let wt = crate::core::worktree::create(h, &cwd, &req)?;
                // The script is a POSIX executable run through `env`; a
                // Windows host has neither.
                let setup = (h.separator() == '/')
                    .then(|| setup::find(h, &wt.path))
                    .flatten()
                    .zip(setup::env(h, &wt.main_root, &wt.path));
                Ok::<_, String>((Created { wt, setup }, start))
            },
            move |this, result, window, cx| {
                let owns_prompt = this
                    .worktree_prompt
                    .as_ref()
                    .is_some_and(|open| open.name.entity_id() == prompt);
                let can_launch = owns_prompt
                    && this.workspace == owner
                    && same_worktree_host(&requested_host, cx)
                    && this.worktree_launch_route_current(source_workspace.as_ref(), host_id, cx);
                match result {
                    Ok((created, _)) if !can_launch => {
                        if owns_prompt {
                            this.cancel_worktree_prompt(window, cx);
                        }
                        notify_checkout_created(&created.wt, window, cx);
                    }
                    Ok((created, start)) => {
                        this.worktree_prompt = None;
                        this.start_worktree(
                            requested_host,
                            source_workspace,
                            created,
                            start,
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        if owns_prompt && let Some(p) = this.worktree_prompt.as_mut() {
                            p.busy = false;
                        }
                        window.notify_app(
                            lyrel_ui_base::host_ops::failure(
                                t_fmt(L10nKey::AppNewWorktreeFailed, &[("error", &e.to_string())]),
                                &e,
                            ),
                            cx,
                        );
                        cx.notify();
                    }
                }
            },
        );
    }

    /// Open the worktree's tab, running its setup first — once the script's
    /// content has been approved for this repo.
    fn start_worktree(
        &mut self,
        requested_host: lyrel_ui_base::host_ops::SharedHost,
        source_workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        created: Created,
        start: Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = requested_host.id();
        let Created { wt, setup } = created;
        if !wt.carried.skipped.is_empty() {
            let paths = wt
                .carried
                .skipped
                .iter()
                .map(|(p, why)| format!("{p} ({why})"))
                .collect::<Vec<_>>()
                .join(", ");
            window.notify_app(
                t_fmt(L10nKey::AppWorktreeNotCarried, &[("paths", &paths)]),
                cx,
            );
        }
        let agent = start.agent_line;
        let shell_program = start.shell_program;
        let Some((script, env)) = setup else {
            let line = setup::launch_line(&wt.path, None, agent, &shell_program);
            self.open_worktree_tab(wt, line, source_workspace, host, window, cx);
            return;
        };
        let key = setup::trust_key(host, &wt.main_root);
        if cx.global::<Config>().worktree_setup_trust.get(&key) == Some(&script.digest) {
            let line = setup::launch_line(
                &wt.path,
                Some((&script.script, &env)),
                agent,
                &shell_program,
            );
            self.open_worktree_tab(wt, line, source_workspace, host, window, cx);
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            t(L10nKey::AppWorktreeSetupTitle),
            Some(&t_fmt(
                L10nKey::AppWorktreeSetupDetail,
                &[("path", &script.script.display().to_string())],
            )),
            &crate::ui::confirm_answers(
                t(L10nKey::AppWorktreeSetupRun),
                t(L10nKey::AppWorktreeSetupSkip),
            ),
            cx,
        );
        let owner = self.workspace;
        cx.spawn_in(window, async move |this, cx| {
            let run = matches!(answer.await, Ok(0));
            let _ = this.update_in(cx, |this, window, cx| {
                if this.workspace != owner
                    || !this.worktree_launch_route_current(source_workspace.as_ref(), host, cx)
                    || !same_worktree_host(&requested_host, cx)
                {
                    notify_checkout_created(&wt, window, cx);
                    return;
                }
                if run {
                    this.update_config(cx, |cfg| {
                        cfg.worktree_setup_trust.insert(key, script.digest.clone());
                    });
                }
                let setup = run.then_some((script.script.as_path(), env.as_slice()));
                let line = setup::launch_line(&wt.path, setup, agent, &shell_program);
                // The trust dialog sat open on UI time; open_worktree_tab
                // re-validates the route before the pane is spawned.
                this.open_worktree_tab(wt, line, source_workspace, host, window, cx);
            });
        })
        .detach();
    }

    fn close_worktree_start_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.worktree_prompt.as_mut().filter(|p| p.agent_menu) {
            p.agent_menu = false;
            cx.notify();
        }
    }

    /// The Start dropdown: Shell, then every agent this machine offers.
    fn render_worktree_start(&self, p: &WorktreePrompt, cx: &mut Context<Self>) -> Div {
        use crate::ui::settings::kit;
        let tk = kit::Tk::of(cx);
        let current = p.agent.map_or(t(L10nKey::WorktreePromptShell), |i| {
            p.agents[i].display_name()
        });
        let trigger = dialog::select_well("worktree-start", current, cx)
            // Not a click on the form, which closes the menu this reopens.
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(p) = this.worktree_prompt.as_mut() {
                    p.agent_menu = !p.agent_menu;
                    cx.notify();
                }
            }));
        let menu = p.agent_menu.then(|| {
            let choices = std::iter::once((None, t(L10nKey::WorktreePromptShell))).chain(
                p.agents
                    .iter()
                    .enumerate()
                    .map(|(i, a)| (Some(i), a.display_name())),
            );
            let mut panel = kit::menu_panel(&tk).min_w(px(220.));
            for (row, (choice, label)) in choices.enumerate() {
                panel = panel.child(
                    kit::menu_row(
                        gpui_kit::ElementId::NamedInteger("worktree-start-item".into(), row as u64),
                        false,
                        &tk,
                    )
                    .child(kit::check_mark(choice == p.agent, &tk))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = this.worktree_prompt.as_mut() {
                            p.agent = choice;
                            p.agent_menu = false;
                            cx.notify();
                        }
                    })),
                );
            }
            // `popover_below` measures from a 26px settings trigger.
            kit::popover_below(false, dialog::FIELD_H - 26. + 4., panel)
        });
        dialog::labelled_control(
            t(L10nKey::WorktreePromptAgent),
            div().relative().child(trigger).children(menu),
            cx,
        )
    }

    pub(crate) fn render_worktree_prompt_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = self.worktree_prompt.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let name_now = p.name.read(cx).value().trim().to_string();
        let branch_now = p.branch.read(cx).value().trim().to_string();
        // Submitting falls back from one field to the other, so either alone
        // is enough; only both blank has nothing to name a worktree after.
        // Offering Create there is offering a click that can only fail.
        let nothing_to_name = name_now.is_empty() && branch_now.is_empty();
        // Preview what submitting would actually make, which is the same
        // fallback: with only a branch typed, the worktree takes its name, and
        // showing "…" there described a path that would never be created.
        let effective = match name_now.is_empty() {
            true => branch_now.as_str(),
            false => name_now.as_str(),
        };
        let preview = p
            .host
            .join(
                &p.dir,
                if effective.is_empty() {
                    "…"
                } else {
                    effective
                },
            )
            .display()
            .to_string();
        let preview =
            lyrel_ui_base::path_display::readable_path_for_os(&preview, p.host.os()).into_owned();
        let mono = cx.theme().mono_font_family.clone();
        let meta = move |text: String| {
            div()
                .truncate()
                .text_size(rems(META_MONO))
                .font_family(mono.clone())
                .text_color(muted)
                .child(text)
        };
        let setup_note = match (p.has_setup, p.setup_hint) {
            (true, _) => Some(t(L10nKey::WorktreePromptSetup).to_string()),
            (false, Some(command)) => Some(t_fmt(
                L10nKey::WorktreePromptSetupHint,
                &[("command", command)],
            )),
            (false, None) => None,
        };
        // Only an agent that can open on a first message gets the Task box;
        // for the rest it would be a field that does nothing.
        let takes_task = p
            .agent
            .is_some_and(|i| p.agents[i].prompt_args("").is_some());
        let start = (!p.agents.is_empty()).then(|| self.render_worktree_start(p, cx));

        let rungs = dialog::popover_rungs(cx);
        let card = dialog::card(
            "worktree-prompt-card",
            t(L10nKey::WorktreePromptTitle),
            440.,
            cx,
        )
        .test_support()
        .child(dialog::header(t(L10nKey::WorktreePromptTitle), cx))
        .child(
            dialog::body()
                // A click anywhere else in the form closes the Start menu.
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|this, _: &gpui_kit::MouseDownEvent, _, cx| {
                        this.close_worktree_start_menu(cx)
                    }),
                )
                // The path preview hangs off the Name field it follows,
                // closer to it than the next field is.
                .child(
                    dialog::labelled(t(L10nKey::WorktreePromptName), Input::new(&p.name), cx)
                        .child(meta(preview)),
                )
                .child(dialog::labelled(
                    t(L10nKey::WorktreePromptBranch),
                    Input::new(&p.branch),
                    cx,
                ))
                .child(
                    dialog::labelled(t(L10nKey::WorktreePromptBase), Input::new(&p.base), cx)
                        .children(setup_note.map(meta)),
                )
                .children(start)
                .when(takes_task, |body| {
                    body.child(dialog::labelled(
                        t(L10nKey::WorktreePromptTask),
                        Input::new(&p.task),
                        cx,
                    ))
                }),
        )
        .child(
            dialog::footer(cx)
                .child(dialog::button(
                    "worktree-cancel",
                    t(L10nKey::Cancel),
                    Tone::Secondary,
                    true,
                    rungs,
                    cx,
                    cx.listener(|this, _, window, cx| this.cancel_worktree_prompt(window, cx)),
                ))
                .child(dialog::button(
                    "worktree-create",
                    if p.busy {
                        t(L10nKey::WorktreePromptCreating)
                    } else {
                        t(L10nKey::WorktreePromptCreate)
                    },
                    Tone::Primary,
                    !(p.busy || nothing_to_name),
                    rungs,
                    cx,
                    cx.listener(|this, _, window, cx| this.submit_worktree_prompt(window, cx)),
                )),
        );

        Some(
            div()
                .absolute()
                .inset_0()
                // The backdrop already swallowed every click in the window; it
                // just did not look like it did. A scrim says the app is
                // waiting, and clicking it backs out — the same gesture the
                // palette and the switcher already answer to.
                .bg(lyrel_ui_base::presets::scrim_fill(cx))
                .on_key_down(
                    cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                        if ev.keystroke.key != "escape" {
                            return;
                        }
                        // Escape backs out one level: an open menu first.
                        if this.worktree_prompt.as_ref().is_some_and(|p| p.agent_menu) {
                            this.close_worktree_start_menu(cx);
                        } else {
                            this.cancel_worktree_prompt(window, cx);
                        }
                    }),
                )
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|this, _: &gpui_kit::MouseDownEvent, window, cx| {
                        this.cancel_worktree_prompt(window, cx)
                    }),
                )
                .flex()
                .flex_col()
                .items_center()
                .justify_start()
                .pt(px(crate::ui::switcher::CARD_TOP))
                .child(dialog::enter("worktree-prompt-card-entrance", card, cx))
                .into_any_element(),
        )
    }
}
