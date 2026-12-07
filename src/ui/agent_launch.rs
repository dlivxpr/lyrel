//! Quick launch for the coding agents this machine can run (#955).
//!
//! Launching an agent never types into a pane that already exists. It opens a
//! new shell — a tab in the active tab's directory, or a split when the entry
//! point was asked for one — and types the agent's command line into *that*
//! shell once it is there. The agent then runs the way a hand-typed one does:
//! the daemon detects it from the pane's foreground, status and resume work as
//! usual, and quitting it leaves the shell behind.
//!
//! Which agents are offered: on this computer, those whose launch program is
//! on `PATH`. On a connected Managed Remote workspace, installed agents are
//! probed off the UI thread via `Host::resolve_executable` and merged with any
//! agents already seen running in that workspace (`WindowView::seen_agents`).
//! Either way the order is frecency, recorded the way saved SSH hosts' is.

use crate::ui::notification_history::NotificationWindowExt as _;
use std::collections::HashMap;
use std::sync::LazyLock;

use gpui_kit::{App, Axis, Context, Window};

use crate::core::cli_agent::{CLIAgent, launch_program, program_on_path};
use crate::ui::app::{LyrelApp, SpawnWhere};
use crate::ui::pane::PaneSlot;
use crate::ui::session_history::{OpenSessionMatch, match_open_session_scope};
use crate::ui::settings::arguments::join_shell_args;
use crate::ui::tab::presentation::SpawnAs;
use lyrel_core::core::config::{ProfileUsage, unix_now};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t_fmt};
use lyrel_ui_base::session::WorkspaceStore;

/// How the keymap spells "launch this agent": `LaunchAgent:omp`.
const LAUNCH_ACTION_PREFIX: &str = "LaunchAgent:";

/// One keymap action name per agent, in [`CLIAgent::ALL`] order.
pub(crate) fn launch_action_names() -> &'static [(CLIAgent, String)] {
    static NAMES: LazyLock<Vec<(CLIAgent, String)>> = LazyLock::new(|| {
        CLIAgent::ALL
            .into_iter()
            .map(|agent| (agent, format!("{LAUNCH_ACTION_PREFIX}{}", agent.slug())))
            .collect()
    });
    &NAMES
}

pub(crate) fn launch_action_name(agent: CLIAgent) -> &'static str {
    launch_action_names()
        .iter()
        .find(|(a, _)| *a == agent)
        .map(|(_, name)| name.as_str())
        .expect("every agent has a launch action")
}

pub(crate) fn agent_for_launch_action(action: &str) -> Option<CLIAgent> {
    action
        .strip_prefix(LAUNCH_ACTION_PREFIX)
        .and_then(CLIAgent::from_slug)
}

/// The agents whose launch program is on `path`, in [`CLIAgent::ALL`] order.
/// An agent with an `agent_launch` override is looked up by the override's
/// program, since that is what the launch will run.
pub(crate) fn installed_on(
    path: &std::ffi::OsStr,
    overrides: &HashMap<String, String>,
) -> Vec<CLIAgent> {
    CLIAgent::ALL
        .into_iter()
        .filter(|agent| {
            launch_program(&agent.launch_command(overrides))
                .is_some_and(|program| program_on_path(&program, path))
        })
        .collect()
}

/// The agents whose launch program resolves on `host` via
/// `Host::resolve_executable`, in [`CLIAgent::ALL`] order.
pub(crate) fn installed_on_host(
    host: &dyn lyrel_core::host::Host,
    overrides: &HashMap<String, String>,
) -> Vec<CLIAgent> {
    CLIAgent::ALL
        .into_iter()
        .filter(|agent| {
            launch_program(&agent.launch_command(overrides))
                .is_some_and(|program| host.resolve_executable(&program).ok().flatten().is_some())
        })
        .collect()
}

/// `agents` most-used-first by frecency score; agents with the same score
/// keep the order they came in.
pub(crate) fn by_frecency(
    agents: impl IntoIterator<Item = CLIAgent>,
    usage: &HashMap<String, ProfileUsage>,
    now: u64,
) -> Vec<CLIAgent> {
    let score = |agent: &CLIAgent| usage.get(agent.slug()).map(|u| u.score(now)).unwrap_or(0.0);
    let mut agents: Vec<CLIAgent> = agents.into_iter().collect();
    agents.sort_by(|a, b| {
        score(b)
            .partial_cmp(&score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    agents
}

/// The agent "New Agent Tab" opens: of `offered`, the one launched or seen
/// most recently; the first offered when none has been used yet.
pub(crate) fn most_recent(
    offered: &[CLIAgent],
    usage: &HashMap<String, ProfileUsage>,
) -> Option<CLIAgent> {
    let last_used = |agent: &CLIAgent| usage.get(agent.slug()).map_or(0, |u| u.last_used);
    offered
        .iter()
        .copied()
        .filter(|agent| last_used(agent) > 0)
        // `max_by_key` keeps the last of equals; reversed, that is the first.
        .rev()
        .max_by_key(last_used)
        .or_else(|| offered.first().copied())
}

/// The `agent_launch` line "Set Current Launch Args as Default" writes for a
/// pane that `agent` is running in with `argv`.
pub(crate) fn launch_line_to_save(agent: CLIAgent, argv: &[String]) -> Option<String> {
    agent
        .launch_argv_for_default(argv)
        .map(|argv| join_shell_args(&argv))
}

/// Make `line` the command `agent` is launched with from now on.
pub(crate) fn remember_launch_line(cfg: &mut Config, agent: CLIAgent, line: String) {
    // One entry per agent, whatever case an existing key was written in.
    cfg.agent_launch
        .retain(|slug, _| CLIAgent::from_slug(slug) != Some(agent));
    cfg.agent_launch.insert(agent.slug().to_string(), line);
}

/// How long a new shell is given to reach its first prompt before a queued
/// command is typed anyway.
const PROMPT_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
const PROMPT_POLL: std::time::Duration = std::time::Duration::from_millis(50);
// History activation cannot fall back to blind typing. Allow login profiles
// time to start and report their first prompt, including on remote hosts.
const HISTORY_PROMPT_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Type `command` into the shell `slot` holds — now if it is up, or the
/// moment it lands if it is still connecting.
///
/// A shell that is up is not yet at its prompt: typed straight in, the line
/// was echoed by the tty above everything the shell prints while it starts (a
/// banner, `fastfetch`) and read only afterwards. It waits for the shell's
/// first prompt instead — up to [`PROMPT_WAIT`], for a shell with no
/// integration to say when that is.
pub(crate) fn run_when_ready(slot: &PaneSlot, command: String, cx: &mut App) {
    let cfg = cx.global::<Config>();
    let aliases =
        lyrel_core::core::config::detection_aliases(&cfg.agent_commands, &cfg.agent_launch);
    // Only the executable or an explicit mapping selects an agent. Do not
    // search interpreter arguments or inspect arbitrary wrapper contents.
    let agent = crate::core::cli_agent::parse_command_argv(&command)
        .ok()
        .and_then(|argv| {
            argv.iter()
                .find(|arg| !arg.contains('='))
                .and_then(|program| {
                    CLIAgent::detect_from_argv_with(std::slice::from_ref(program), &aliases)
                })
        });
    run_known_agent_when_ready(slot, command, agent, cx);
}

/// Type an already-scoped command — a prepared resume/fork line — into the
/// shell. The session operation encoded it for this shell and its environment;
/// running the launch encoder again would reject the Hermes presence marker
/// (`${KITTY_WINDOW_ID-lyrel}`), which is a shell expansion rather than a
/// literal argv token.
pub(crate) fn run_prepared_when_ready(slot: &PaneSlot, command: String, cx: &mut App) {
    match slot {
        PaneSlot::Ready(view) => {
            let view = view.downgrade();
            cx.spawn(async move |cx| {
                wait_for_prompt(&view, cx).await;
                let _ = view.update_in(cx, |view, _window, _cx| view.run_command_line(&command));
            })
            .detach();
        }
        PaneSlot::Connecting(pending) => {
            pending.update(cx, |pending, _| pending.run_prepared_when_ready(command))
        }
        PaneSlot::Next(view) => view.update(cx, |view, cx| view.run(command, cx)),
    }
}

async fn wait_for_prompt(
    view: &gpui_kit::WeakEntity<crate::legacy_terminal::view::TerminalView>,
    cx: &mut gpui_kit::AsyncApp,
) {
    let deadline = std::time::Instant::now() + PROMPT_WAIT;
    loop {
        let ready = view
            .read_with(cx, |view, _| view.terminal.at_prompt())
            .unwrap_or(true);
        if ready || std::time::Instant::now() >= deadline {
            break;
        }
        cx.background_executor().timer(PROMPT_POLL).await;
    }
}

pub(crate) fn run_known_agent_when_ready(
    slot: &PaneSlot,
    command: String,
    agent: Option<CLIAgent>,
    cx: &mut App,
) {
    match slot {
        PaneSlot::Ready(view) => {
            let view = view.downgrade();
            cx.spawn(async move |cx| {
                wait_for_prompt(&view, cx).await;
                let Ok((host, shell)) = view.read_with(cx, |view, cx| {
                    let shell = view.shell_spec().map(|spec| spec.program).or_else(|| {
                        // Only local panes inherit the desktop's shell setting.
                        (view.host_id().is_local() && view.ssh_spec().is_none())
                            .then(|| {
                                cx.global::<Config>()
                                    .shell
                                    .as_ref()
                                    .map(|shell| shell.program.clone())
                            })
                            .flatten()
                    });
                    (view.host(cx), shell)
                }) else {
                    return;
                };
                let _ = view.update_in(cx, |_view, window, cx| {
                    let Some(host) = host else {
                        let error = "the launch host is disconnected".to_string();
                        window.notify_app(
                            crate::ui::notification_history::Notification::error(t_fmt(
                                L10nKey::AppAgentLaunchRejected,
                                &[("error", &error)],
                            ))
                            .autohide(false),
                            cx,
                        );
                        return;
                    };
                    lyrel_ui_base::host_ops::HostOps::run_in(
                        host,
                        window,
                        cx,
                        move |host| {
                            match agent {
                                Some(agent) => lyrel_core::host::session_operations::scoped_agent_launch_command(
                                    host, agent, &command, shell.as_deref(),
                                ),
                                None => lyrel_core::host::session_operations::scoped_launch_command(
                                    host, &command, shell.as_deref(),
                                ),
                            }
                            .map_err(|error| error.to_string())
                        },
                        |view, result, window, cx| match result {
                            Ok(command) => view.run_command_line(&command),
                            Err(error) => {
                                log::error!("agent launch rejected: {error}");
                                window.notify_app(
                                    crate::ui::notification_history::Notification::error(t_fmt(
                                        L10nKey::AppAgentLaunchRejected,
                                        &[("error", &error)],
                                    ))
                                    .autohide(false),
                                    cx,
                                );
                            }
                        },
                    );
                });
            })
            .detach();
        }
        PaneSlot::Connecting(pending) => {
            pending.update(cx, |pending, _| {
                pending.run_known_agent_when_ready(command, agent)
            });
        }
        PaneSlot::Next(view) => view.update(cx, |view, cx| view.run(command, cx)),
    }
}

/// What resuming — or forking — a saved agent session needs beyond the window
/// and context. Built by the command dispatch that already holds the pieces.
#[derive(Clone)]
pub(crate) struct ResumeSessionRequest {
    pub(crate) agent: CLIAgent,
    pub(crate) session_id: String,
    pub(crate) cwd: Option<std::path::PathBuf>,
    pub(crate) host_id: lyrel_ui_base::host_ops::HostId,
    pub(crate) scope: Option<lyrel_core::host::session_operations::SessionScope>,
    pub(crate) fork: bool,
}

#[derive(Clone, Copy)]
enum SessionPlacement {
    NewTab,
    History,
}

/// What the search for an already-open pane settled. `Unconfirmed` names a
/// same-ID writer whose store the row cannot be checked against: neither
/// focusing it (it may be another store's record) nor resuming (it may
/// already be this one) is safe, so the caller surfaces the identity
/// failure instead of starting a second writer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusHistoryOutcome {
    Focused,
    NoMatch,
    Unconfirmed,
}

/// A launched exact resume whose native conversation identity has not been
/// observed yet. The observer hook reports `conversationId` after the TUI
/// starts; if it reports a different id, upstream opened another conversation
/// and the resume was not exact (#385). Only Antigravity has an authoritative
/// post-launch conversation identity, so only it records an expectation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExactResumeExpectation {
    pub(crate) pane: gpui_kit::EntityId,
    pub(crate) agent: CLIAgent,
    pub(crate) session_id: String,
}

/// How an open pane's same-host agent/native ID relates to a saved session
/// row, or `None` when the pane is not a same-ID candidate at all.
///
/// The durable store semantics live in
/// [`crate::ui::session_history::match_open_session_scope`]: an exact native
/// file when both sides name one, otherwise the durable selectors each side
/// states. `Unconfirmed` is not a match and not a known-different session —
/// it is the answer that must never start a second writer.
fn pane_open_session_match(
    view: &crate::legacy_terminal::view::TerminalView,
    request: &ResumeSessionRequest,
    cx: &App,
) -> Option<OpenSessionMatch> {
    if view.terminal.exited
        || view.host_id() != request.host_id
        || view.agent() != Some(request.agent)
    {
        return None;
    }
    let state = view.agent_session()?;
    if state.session_id.as_deref() != Some(request.session_id.as_str()) {
        return None;
    }
    if request.agent == CLIAgent::Antigravity {
        // `conversationId` is the UUID the CLI itself assigns inside the one
        // user-level Antigravity CLI store. A pane on the same Host reporting
        // that exact id is the same conversation; the observer hook's
        // `transcriptPath` and the index scan's derived brain path need not be
        // byte-identical for the focus decision, and focusing never starts a
        // second writer (#385).
        return Some(OpenSessionMatch::Same);
    }
    // The pane's host names the path semantics its session files use; a
    // remote pane's `/tmp/x` must not be compared as this client's path.
    let separator = view
        .host(cx)
        .map_or(std::path::MAIN_SEPARATOR, |host| host.separator());
    Some(match_open_session_scope(
        request.scope.as_ref(),
        state.readout.session_scope.as_ref(),
        separator,
    ))
}

/// Say why a same-ID pane was neither focused nor resumed over: its store
/// could not be checked against the selected row, and choosing either way
/// could leave two writers on one native session.
fn notify_unconfirmed_session(
    request: &ResumeSessionRequest,
    window: &mut Window,
    cx: &mut Context<LyrelApp>,
) {
    window.notify_app(
        crate::ui::notification_history::Notification::error(t_fmt(
            L10nKey::AppSessionOpenUnconfirmed,
            &[("id", &request.session_id)],
        ))
        .autohide(false),
        cx,
    );
}

fn history_destination_ready(
    view: &crate::legacy_terminal::view::TerminalView,
    prepared: &lyrel_core::host::session_operations::PreparedSession,
    cx: &App,
) -> bool {
    if view.host_id().0 != prepared.host_id || !view.idle_shell_ready_for_reuse() {
        return false;
    }
    view.host_cwd().is_some_and(|cwd| {
        let separator = view
            .host(cx)
            .map_or(std::path::MAIN_SEPARATOR, |host| host.separator());
        crate::core::agent_history::directory_matches_with(&cwd, &prepared.cwd, separator)
    })
}

impl LyrelApp {
    /// Probe installed coding agents on the active connected Managed Remote host
    /// via `Host::resolve_executable` off the UI thread so Quick Launch lists
    /// them before any agent has been observed running.
    pub(crate) fn refresh_remote_agents(&mut self, cx: &mut Context<Self>) {
        let host_id = self.spawn_host(cx);
        self.remote_agents_host = host_id;
        self.remote_agents_seq = self.remote_agents_seq.wrapping_add(1);
        let seq = self.remote_agents_seq;
        if host_id.is_local() {
            self.remote_agents.clear();
            return;
        }
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::get(cx, host_id)
            .filter(|host| host.is_connected())
        else {
            self.remote_agents.clear();
            cx.notify();
            return;
        };
        let overrides = cx.global::<Config>().agent_launch.clone();
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |h| installed_on_host(h, &overrides),
            move |app, found, cx| {
                if app.remote_agents_host != host_id || app.remote_agents_seq != seq {
                    return;
                }
                app.remote_agents = found;
                app.refresh_browser_offered_agents(cx);
                cx.notify();
            },
        );
    }

    /// The agents this window's quick launch offers, most likely first.
    pub(crate) fn offered_agents(&self, cx: &App) -> Vec<CLIAgent> {
        let cfg = cx.global::<Config>();
        let candidates = match WorkspaceStore::all(cx)
            .get(self.workspace)
            .filter(|view| view.is_remote())
        {
            Some(view) => {
                let mut agents = if self.remote_agents_host == view.host_id() {
                    self.remote_agents.clone()
                } else {
                    Vec::new()
                };
                for slug in &view.seen_agents {
                    if let Some(agent) = CLIAgent::from_slug(slug)
                        && !agents.contains(&agent)
                    {
                        agents.push(agent);
                    }
                }
                agents
            }
            None => installed_on(
                &std::env::var_os("PATH").unwrap_or_default(),
                &cfg.agent_launch,
            ),
        };
        by_frecency(candidates, &cfg.agent_frecency, unix_now())
    }

    /// Open a new shell for `agent` and start it there.
    pub(crate) fn launch_agent(
        &mut self,
        agent: CLIAgent,
        at: SpawnWhere,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = agent.launch_command(&cx.global::<Config>().agent_launch);
        let slot = match at {
            SpawnWhere::NewTab => {
                let cwd = self.tabs.get(self.tabs.active_index()).and_then(|t| {
                    t.pane
                        .focused_or_first(window, cx)
                        .and_then(|leaf| leaf.read(cx).spawnable_cwd())
                });
                self.new_tab_slot(cwd, None, window, cx)
            }
            SpawnWhere::Split => self.split_slot(
                Axis::Horizontal,
                Some(SpawnAs::Shell(None)),
                None,
                window,
                cx,
            ),
        };
        // Nothing opened (the spawn failed, or this workspace cannot host a
        // shell right now), and the reason is already on screen. The command
        // goes nowhere rather than into whatever pane was focused before.
        let Some(slot) = slot else {
            log::warn!("no pane opened for {}; not launching it", agent.slug());
            return;
        };
        run_known_agent_when_ready(&slot, command, Some(agent), cx);
        // Recency only: the run is counted when the pane reports the agent
        // actually running, so a launch and its detection are one use, not two.
        self.update_config(cx, |cfg| {
            cfg.agent_frecency
                .entry(agent.slug().to_string())
                .or_default()
                .last_used = unix_now();
        });
    }

    /// Open a right split in the current tab for `agent`, start it there,
    /// and deliver `prompt` once the agent is detected running in that pane.
    pub(crate) fn launch_agent_with_prompt(
        &mut self,
        agent: CLIAgent,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(active_tab) = self.tabs.get(self.tabs.active_index()) else {
            return false;
        };
        let active_tab_id = active_tab.id();
        let existing_panes: std::collections::HashSet<u64> = active_tab
            .pane
            .leaves()
            .into_iter()
            .filter_map(|slot| slot.terminal().map(|view| view.read(cx).pane_id))
            .collect();

        let command = agent.launch_command(&cx.global::<Config>().agent_launch);
        let Some(slot) = self.split_slot(
            Axis::Horizontal,
            Some(SpawnAs::Shell(None)),
            None,
            window,
            cx,
        ) else {
            log::warn!(
                "no split pane opened for {}; not launching it",
                agent.slug()
            );
            return false;
        };
        run_known_agent_when_ready(&slot, command, Some(agent), cx);
        self.update_config(cx, |cfg| {
            cfg.agent_frecency
                .entry(agent.slug().to_string())
                .or_default()
                .last_used = unix_now();
        });

        let ready_view = slot.terminal().map(|view| view.downgrade());
        cx.spawn(async move |this, cx| {
            // Wait up to 20s for the split pane to land and the coding agent to start.
            for _ in 0..100 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let target = if let Some(weak) = ready_view.as_ref() {
                    match weak.read_with(cx, |view, cx| {
                        (
                            view.agent() == Some(agent),
                            view.agent_prompt_error(cx).is_some(),
                        )
                    }) {
                        Ok((true, false)) => Some(weak.clone()),
                        Ok((_, true)) | Err(_) => return,
                        Ok((false, false)) => None,
                    }
                } else {
                    match this.read_with(cx, |app, cx| {
                        let tab = app.tabs.iter().find(|t| t.id() == active_tab_id)?;
                        for slot in tab.pane.leaves() {
                            let Some(view) = slot.terminal() else {
                                continue;
                            };
                            let terminal = view.read(cx);
                            if !existing_panes.contains(&terminal.pane_id)
                                && terminal.agent() == Some(agent)
                                && terminal.agent_prompt_error(cx).is_none()
                            {
                                return Some(view.downgrade());
                            }
                        }
                        None
                    }) {
                        Ok(found) => found,
                        Err(_) => return,
                    }
                };
                if let Some(weak) = target {
                    // Brief settle so the agent's TUI input is ready to receive paste.
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(350))
                        .await;
                    let _ = weak.read_with(cx, |view, cx| {
                        let _ = view.deliver_agent_prompt(&prompt, cx);
                    });
                    return;
                }
            }
        })
        .detach();
        true
    }

    /// Focus the matching pane or reopen the session on its owning host and
    /// source directory. Use the configured launch flags with the native scope.
    ///
    /// With `fork`, the session is branched instead: the agent starts a new
    /// one from its history and the original is left as it was.
    pub(crate) fn resume_session(
        &mut self,
        request: ResumeSessionRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ResumeSessionRequest {
            agent,
            session_id,
            cwd,
            host_id,
            scope,
            fork,
        } = request.clone();
        use lyrel_core::host::session_operations::{SessionOperation, SessionOperationKind};
        if fork && agent.fork_label().is_none() {
            window.notify_app(
                t_fmt(
                    L10nKey::AppForkIndependentUnavailable,
                    &[("name", agent.display_name())],
                ),
                cx,
            );
            return;
        }
        let Some(cwd) = cwd else {
            window.notify_app(lyrel_ui_base::i18n::t(L10nKey::AppPaneNoKnownDirectory), cx);
            return;
        };
        if !fork {
            match self.focus_history_session(&request, window, cx) {
                FocusHistoryOutcome::Focused => return,
                FocusHistoryOutcome::Unconfirmed => {
                    notify_unconfirmed_session(&request, window, cx);
                    return;
                }
                FocusHistoryOutcome::NoMatch => {}
            }
        }
        if self.spawn_host(cx) != host_id {
            window.notify_app(
                crate::ui::notification_history::Notification::error(
                    "the selected history belongs to another host",
                ),
                cx,
            );
            return;
        }
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id) else {
            window.notify_app(
                lyrel_ui_base::i18n::t(L10nKey::RemoteNoticeDisconnected),
                cx,
            );
            return;
        };
        let launch = agent.launch_command(&cx.global::<Config>().agent_launch);
        let launch_argv = match crate::core::cli_agent::parse_command_argv(&launch) {
            Ok(argv) if !argv.is_empty() => argv,
            _ => {
                window.notify_app(
                    crate::ui::notification_history::Notification::error(
                        "the configured agent launch is not a literal argv command",
                    ),
                    cx,
                );
                return;
            }
        };
        let mut scope = scope.unwrap_or_default();
        if host_id.is_local() {
            scope.shell_program = Some(
                cx.global::<Config>()
                    .shell
                    .as_ref()
                    .map(|shell| shell.program.clone())
                    .unwrap_or_else(crate::core::shells::login_shell),
            );
        } else {
            // A new remote pane uses that Host's default, not a saved shell
            // selector or the Windows desktop's platform fallback.
            scope.shell_program = None;
        }
        let request = SessionOperation {
            expected_host: host_id.0,
            agent,
            kind: if fork {
                SessionOperationKind::Fork
            } else {
                SessionOperationKind::Resume
            },
            source_id: session_id,
            cwd,
            launch_argv,
            scope,
        };
        let placement = if fork {
            SessionPlacement::NewTab
        } else {
            SessionPlacement::History
        };
        self.prepare_session_launch(host, request, placement, window, cx);
    }

    /// Record that this pane's launched exact resume must report its target
    /// conversation. The observer hook's `conversationId` is authoritative
    /// (#384); when it names another id, upstream did not open the requested
    /// conversation and the workbench says so instead of pretending success.
    /// Other adapters have no post-launch conversation identity to compare,
    /// so they record nothing.
    pub(crate) fn expect_exact_resume(
        &mut self,
        view: &gpui_kit::Entity<crate::legacy_terminal::view::TerminalView>,
        prepared: &lyrel_core::host::session_operations::PreparedSession,
    ) {
        if prepared.agent != CLIAgent::Antigravity || prepared.created {
            return;
        }
        let Some(target) = prepared.target_id.as_deref() else {
            return;
        };
        let pane = view.entity_id();
        self.exact_resumes.retain(|entry| entry.pane != pane);
        self.exact_resumes.push(ExactResumeExpectation {
            pane,
            agent: prepared.agent,
            session_id: target.to_string(),
        });
    }

    /// A closed pane can never report the resume it was started for.
    pub(crate) fn forget_exact_resume(&mut self, pane: gpui_kit::EntityId) {
        self.exact_resumes.retain(|entry| entry.pane != pane);
    }

    /// Compare the pane's now-reported conversation with the exact resume it
    /// was started for. A different id is a failed exact resume: the upstream
    /// CLI ignored or replaced the requested selector. The new conversation is
    /// left alone; only the outcome is reported.
    pub(crate) fn note_agent_session_changed(
        &mut self,
        view: &gpui_kit::Entity<crate::legacy_terminal::view::TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = view.entity_id();
        let Some(index) = self
            .exact_resumes
            .iter()
            .position(|entry| entry.pane == pane)
        else {
            return;
        };
        let (agent, expected) = {
            let entry = &self.exact_resumes[index];
            (entry.agent, entry.session_id.clone())
        };
        let (live_agent, live_id) = {
            let view = view.read(cx);
            (
                view.agent(),
                view.agent_session().and_then(|state| state.session_id),
            )
        };
        // The pane has not reported an agent identity yet; keep waiting for
        // the hook instead of guessing from the launch line.
        if live_agent.is_none() && live_id.is_none() {
            return;
        }
        self.exact_resumes.remove(index);
        if live_agent != Some(agent) {
            return;
        }
        let Some(actual) = live_id else {
            return;
        };
        if actual == expected {
            return;
        }
        window.notify_app(
            crate::ui::notification_history::Notification::error(t_fmt(
                L10nKey::AppSessionResumeOpenedDifferent,
                &[("expected", expected.as_str()), ("actual", actual.as_str())],
            ))
            .autohide(false),
            cx,
        );
    }

    pub(crate) fn open_prepared_session(
        &mut self,
        prepared: lyrel_core::host::session_operations::PreparedSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.spawn_host(cx).0 != prepared.host_id {
            self.notify_session_operation_error(
                prepared.opening_failed("the selected workspace moved to another host"),
                window,
                cx,
            );
            return;
        }
        let Some(command) = prepared.command.clone() else {
            self.notify_session_operation_error(
                prepared.opening_failed(
                    "the session exists but its launch context could not be prepared",
                ),
                window,
                cx,
            );
            return;
        };
        let Some(slot) = self.new_tab_slot(Some(prepared.cwd.clone()), None, window, cx) else {
            self.notify_session_operation_error(
                prepared.opening_failed("the prepared session's new pane could not be opened"),
                window,
                cx,
            );
            return;
        };
        match &slot {
            PaneSlot::Connecting(pending) => {
                // The failed connection card retries this exact prepared identity,
                // not the source fork operation.
                pending.update(cx, |pending, _| {
                    pending.resume_agent(
                        Some(prepared.agent),
                        prepared.target_id.clone(),
                        Some(prepared.launch_argv.clone()),
                        Some(prepared.scope.clone()),
                        false,
                    );
                    pending.set_agent_title(prepared.title.clone());
                });
            }
            PaneSlot::Ready(view) => {
                if let Some(title) = prepared.title.as_deref() {
                    view.update(cx, |view, cx| view.seed_session_title(title, cx));
                }
            }
            PaneSlot::Next(_) => {}
        }
        run_prepared_when_ready(&slot, command, cx);
    }

    /// Focus the pane already running exactly this session, in this window or
    /// any other known workspace window. A confirmed match never starts a
    /// second writer: the pane the session already runs in is brought
    /// forward, unmaximized if needed, and focused. A same-ID pane whose
    /// store cannot be confirmed is reported as `Unconfirmed` — the caller
    /// surfaces it rather than deciding between a wrong focus and a
    /// duplicate writer.
    fn focus_history_session(
        &mut self,
        request: &ResumeSessionRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FocusHistoryOutcome {
        // Never read this entity through the registry while it is already
        // leased: self is matched against the registry id and scanned directly.
        let me = cx.entity_id();
        let mut found: Option<(u64, bool)> = None;
        let mut unconfirmed = false;
        for (_, weak) in crate::ui::windows::WindowRegistry::open_windows(cx) {
            let Some(app) = weak.upgrade() else { continue };
            if app.entity_id() == me {
                continue;
            }
            let other = app.read(cx);
            for leaf in other.tabs.iter().flat_map(|tab| tab.pane.terminals()) {
                match pane_open_session_match(leaf.read(cx), request, cx) {
                    Some(OpenSessionMatch::Same) => {
                        found = Some((leaf.entity_id().as_u64(), false));
                        break;
                    }
                    Some(OpenSessionMatch::Unconfirmed) => unconfirmed = true,
                    Some(OpenSessionMatch::Distinct) | None => {}
                }
            }
            if found.is_some() {
                break;
            }
        }
        if found.is_none() {
            for leaf in self.tabs.iter().flat_map(|tab| tab.pane.terminals()) {
                match pane_open_session_match(leaf.read(cx), request, cx) {
                    Some(OpenSessionMatch::Same) => {
                        found = Some((leaf.entity_id().as_u64(), true));
                        break;
                    }
                    Some(OpenSessionMatch::Unconfirmed) => unconfirmed = true,
                    Some(OpenSessionMatch::Distinct) | None => {}
                }
            }
        }
        let Some((leaf_id, own)) = found else {
            return match unconfirmed {
                true => FocusHistoryOutcome::Unconfirmed,
                false => FocusHistoryOutcome::NoMatch,
            };
        };
        if own {
            if let Some(tab_ix) = self.tabs.iter().position(|t| {
                t.pane
                    .leaves()
                    .iter()
                    .any(|l| l.entity_id().as_u64() == leaf_id)
            }) {
                self.activate(tab_ix, window, cx);
                if self
                    .maximized
                    .as_ref()
                    .is_some_and(|m| m.entity_id().as_u64() != leaf_id)
                {
                    self.maximized = None;
                }
                if let Some(leaf) = self.tabs[tab_ix]
                    .pane
                    .leaves()
                    .into_iter()
                    .find(|l| l.entity_id().as_u64() == leaf_id)
                {
                    self.tabs[tab_ix].remember_leaf(leaf.entity_id());
                    self.focus_leaf(&leaf, window, cx);
                }
                cx.notify();
            }
        } else {
            cx.defer(move |cx| crate::ui::tray::reveal_pane(leaf_id, cx));
        }
        FocusHistoryOutcome::Focused
    }

    /// Open a prepared non-fork resume at its destination, chosen and
    /// re-verified synchronously at dispatch: the context pane is reused only
    /// when it is still a verified idle Shell on the session's owning host in
    /// the session's source directory with nothing unsubmitted on its line.
    /// Anything else — a busy pane, an agent, a TUI, unreadiness, or a state
    /// that changed while the prepare ran — opens a new pane to the right, in
    /// the source directory, leaving the original pane's programs and input
    /// untouched. The launch is then typed through the history-safe route,
    /// which proves the destination idle again right before writing and gives
    /// up with a retained, retryable error instead of typing into a program.
    fn open_history_resumed_session(
        &mut self,
        prepared: lyrel_core::host::session_operations::PreparedSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.spawn_host(cx).0 != prepared.host_id {
            self.notify_session_error(
                prepared.opening_failed("the selected workspace moved to another host"),
                SessionPlacement::History,
                window,
                cx,
            );
            return;
        }
        let Some(command) = prepared.command.clone() else {
            self.notify_session_error(
                prepared.opening_failed(
                    "the session exists but its launch context could not be prepared",
                ),
                SessionPlacement::History,
                window,
                cx,
            );
            return;
        };
        if let Some(pane) = self.history_reuse_pane(&prepared, window, cx) {
            pane.update(cx, |view, cx| {
                if let Some(title) = prepared.title.as_deref() {
                    view.seed_session_title(title, cx);
                }
            });
            self.expect_exact_resume(&pane, &prepared);
            // The idle proof above ran on this same turn with no await
            // between it and the write; nothing could have started in the pane
            // since, so the line the command lands on is the empty prompt.
            pane.update(cx, |view, _| view.run_command_line(&command));
            self.focus_leaf(&crate::ui::pane::PaneSlot::Ready(pane.clone()), window, cx);
            cx.notify();
            return;
        }
        let Some(slot) = self.split_slot(
            Axis::Horizontal,
            Some(SpawnAs::Shell(None)),
            Some(prepared.cwd.clone()),
            window,
            cx,
        ) else {
            self.notify_session_error(
                prepared.opening_failed("the restored session's new pane could not be opened"),
                SessionPlacement::History,
                window,
                cx,
            );
            return;
        };
        match &slot {
            PaneSlot::Connecting(pending) => {
                pending.update(cx, |pending, _| {
                    pending.resume_agent(
                        Some(prepared.agent),
                        prepared.target_id.clone(),
                        Some(prepared.launch_argv.clone()),
                        Some(prepared.scope.clone()),
                        false,
                    );
                    pending.set_agent_title(prepared.title.clone());
                });
            }
            PaneSlot::Ready(view) => {
                if let Some(title) = prepared.title.as_deref() {
                    view.update(cx, |view, cx| view.seed_session_title(title, cx));
                }
            }
            PaneSlot::Next(_) => {}
        }
        self.run_history_prepared_when_ready(slot, prepared, window, cx);
    }

    /// The context pane, but only when reusing it is provably safe at this
    /// instant: still the session's owning host, still the session's source
    /// directory, and a verified idle Shell with no unsubmitted input.
    fn history_reuse_pane(
        &self,
        prepared: &lyrel_core::host::session_operations::PreparedSession,
        window: &Window,
        cx: &App,
    ) -> Option<gpui_kit::Entity<crate::legacy_terminal::view::TerminalView>> {
        let pane = self.context_pane(window, cx)?;
        history_destination_ready(pane.read(cx), prepared, cx).then_some(pane)
    }

    /// The history-safe counterpart to `run_prepared_when_ready`. That route
    /// waits out the shell's first prompt and then types unconditionally;
    /// history activation must never inject into a running program, so this
    /// route re-proves the destination idle on every poll and immediately
    /// before the write, and gives up with the retained, retryable error
    /// instead of typing into anything less.
    pub(crate) fn run_history_prepared_when_ready(
        &mut self,
        slot: PaneSlot,
        prepared: lyrel_core::host::session_operations::PreparedSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(command) = prepared.command.clone() else {
            self.notify_session_error(
                prepared.opening_failed(
                    "the session exists but its launch context could not be prepared",
                ),
                SessionPlacement::History,
                window,
                cx,
            );
            return;
        };
        if let PaneSlot::Ready(view) = &slot {
            self.expect_exact_resume(view, &prepared);
        }
        match &slot {
            PaneSlot::Ready(view) => {
                let view = view.downgrade();
                cx.spawn_in(window, async move |this, cx| {
                    let executor = cx.background_executor().clone();
                    let deadline = executor.now() + HISTORY_PROMPT_WAIT;
                    loop {
                        match view.read_with(cx, |view, cx| history_destination_ready(view, &prepared, cx)) {
                            // The pane is gone — closed under the wait; there
                            // is nothing left to type into, and no error to
                            // surface for a pane the user took away.
                            Err(_) => return,
                            Ok(true) => break,
                            Ok(false) => {}
                        }
                        if executor.now() >= deadline {
                            let _ = this.update_in(cx, |app, window, cx| {
                                app.notify_session_error(
                                    prepared.opening_failed(
                                        "the restored session's pane never reported an idle prompt in its source directory",
                                    ),
                                    SessionPlacement::History,
                                    window,
                                    cx,
                                );
                            });
                            return;
                        }
                        executor.timer(PROMPT_POLL).await;
                    }
                    let _ =
                        view.update_in(cx, |view, _window, _cx| view.run_command_line(&command));
                })
                .detach();
            }
            PaneSlot::Connecting(pending) => {
                pending.update(cx, |pending, _| {
                    pending.run_history_prepared_when_ready(command, prepared)
                });
            }
            PaneSlot::Next(view) => view.update(cx, |view, cx| view.run(command, cx)),
        }
    }

    pub(crate) fn notify_session_operation_error(
        &mut self,
        error: lyrel_core::host::session_operations::SessionOperationError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notify_session_error(error, SessionPlacement::NewTab, window, cx);
    }

    fn notify_session_error(
        &mut self,
        error: lyrel_core::host::session_operations::SessionOperationError,
        placement: SessionPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::notification_history::Notification;
        let mut note = Notification::error(error.to_string()).autohide(false);
        if let Some(prepared) = error.retained {
            note = note
                .title(lyrel_ui_base::i18n::t(L10nKey::TryAgain))
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.retry_prepared_session((*prepared).clone(), placement, window, cx);
                }));
        }
        window.notify_app(note, cx);
    }

    fn retry_prepared_session(
        &mut self,
        prepared: lyrel_core::host::session_operations::PreparedSession,
        placement: SessionPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use lyrel_core::host::session_operations::{SessionOperation, SessionOperationKind};
        let Some(target_id) = prepared.target_id else {
            return;
        };
        let host_id = lyrel_ui_base::host_ops::HostId(prepared.host_id);
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id) else {
            window.notify_app(
                lyrel_ui_base::i18n::t(L10nKey::RemoteNoticeDisconnected),
                cx,
            );
            return;
        };
        let mut scope = prepared.scope;
        scope.session_file = prepared.session_file;
        let request = SessionOperation {
            expected_host: prepared.host_id,
            agent: prepared.agent,
            kind: SessionOperationKind::Resume,
            source_id: target_id,
            cwd: prepared.cwd,
            launch_argv: prepared.launch_argv,
            scope,
        };
        self.prepare_session_launch(host, request, placement, window, cx);
    }

    fn prepare_session_launch(
        &mut self,
        host: lyrel_core::host::SharedHost,
        request: lyrel_core::host::session_operations::SessionOperation,
        placement: SessionPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host_id = lyrel_ui_base::host_ops::HostId(request.expected_host);
        let resume = matches!(placement, SessionPlacement::History).then(|| ResumeSessionRequest {
            agent: request.agent,
            session_id: request.source_id.clone(),
            cwd: None,
            host_id,
            scope: Some(request.scope.clone()),
            fork: false,
        });
        if let Some(resume) = resume.as_ref() {
            match self.focus_history_session(resume, window, cx) {
                FocusHistoryOutcome::Focused => return,
                FocusHistoryOutcome::Unconfirmed => {
                    notify_unconfirmed_session(resume, window, cx);
                    return;
                }
                FocusHistoryOutcome::NoMatch => {}
            }
        }
        let source = host.clone();
        lyrel_ui_base::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |host| host.session_operation(&request),
            move |app, result, window, cx| match result {
                Ok(prepared) => {
                    let current = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id);
                    if app.spawn_host(cx) != host_id
                        || !current.is_some_and(|host| std::sync::Arc::ptr_eq(&host, &source))
                        || !source.is_connected()
                    {
                        app.notify_session_error(
                            prepared.opening_failed(
                                "the selected session's host changed while preparing it",
                            ),
                            placement,
                            window,
                            cx,
                        );
                        return;
                    }
                    match placement {
                        SessionPlacement::NewTab => app.open_prepared_session(prepared, window, cx),
                        SessionPlacement::History => match resume
                            .as_ref()
                            .map(|resume| app.focus_history_session(resume, window, cx))
                        {
                            Some(FocusHistoryOutcome::Focused) => {}
                            Some(FocusHistoryOutcome::Unconfirmed) => {
                                if let Some(resume) = resume.as_ref() {
                                    notify_unconfirmed_session(resume, window, cx);
                                }
                            }
                            Some(FocusHistoryOutcome::NoMatch) | None => {
                                app.open_history_resumed_session(prepared, window, cx);
                            }
                        },
                    }
                }
                Err(error) => app.notify_session_error(error, placement, window, cx),
            },
        );
    }

    /// "New Agent Tab": launch the agent used most recently.
    pub(crate) fn new_agent_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let offered = self.offered_agents(cx);
        match most_recent(&offered, &cx.global::<Config>().agent_frecency) {
            Some(agent) => self.launch_agent(agent, SpawnWhere::NewTab, window, cx),
            None => {
                let remote = WorkspaceStore::remote_ref(cx, self.workspace).is_some();
                window.notify_app(
                    lyrel_ui_base::i18n::t(if remote {
                        L10nKey::AppNoAgentSeenHere
                    } else {
                        L10nKey::AppNoAgentOnPath
                    }),
                    cx,
                );
            }
        }
    }

    /// A pane in this window started running `agent`.
    pub(crate) fn note_agent_detected(&mut self, agent: CLIAgent, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            let entry = cfg
                .agent_frecency
                .entry(agent.slug().to_string())
                .or_default();
            entry.count = entry.count.saturating_add(1);
            entry.last_used = unix_now();
        });
        if WorkspaceStore::remote_ref(cx, self.workspace).is_some() {
            WorkspaceStore::record_agent_seen(cx, self.workspace, agent);
        }
    }

    /// "Set Current Launch Args as Default": make the focused pane's agent
    /// launch the way this one was started.
    pub(crate) fn save_agent_launch_args(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.pane.focused_or_first(window, cx))
        else {
            return;
        };
        let view = view.read(cx);
        let Some(agent) = view.agent() else {
            window.notify_app(lyrel_ui_base::i18n::t(L10nKey::AppPaneNoCodingAgent), cx);
            return;
        };
        let name = agent.display_name();
        let Some(line) = view
            .agent_session()
            .and_then(|s| s.launch_argv)
            .and_then(|argv| launch_line_to_save(agent, &argv))
        else {
            window.notify_app(
                t_fmt(L10nKey::AppAgentLaunchArgsUnknown, &[("name", name)]),
                cx,
            );
            return;
        };
        let saved = line.clone();
        self.update_config(cx, |cfg| remember_launch_line(cfg, agent, saved));
        window.notify_app(
            t_fmt(
                L10nKey::AppAgentLaunchSaved,
                &[("name", name), ("command", &line)],
            ),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(pairs: &[(&str, u32, u64)]) -> HashMap<String, ProfileUsage> {
        pairs
            .iter()
            .map(|(slug, count, last_used)| {
                (
                    slug.to_string(),
                    ProfileUsage {
                        count: *count,
                        last_used: *last_used,
                    },
                )
            })
            .collect()
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    const NOW: u64 = 1_800_000_000;
    #[gpui_kit::test]
    fn refused_launch_is_visible_and_actionable(cx: &mut gpui_kit::TestAppContext) {
        use crate::ui::notification_history::{Severity, history};
        let (app, mut window, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        window.update(|window, cx| window.notify_app("launch fixture ready", cx));
        app.update_in(&mut window, |app, window, cx| {
            let view = app
                .tabs
                .first()
                .unwrap()
                .pane
                .focused_or_first(window, cx)
                .unwrap();
            run_when_ready(
                &PaneSlot::Ready(view),
                "PI_IMAGE_PROTOCOL=none SECRET=hidden pi".into(),
                cx,
            );
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        loop {
            window.executor().advance_clock(PROMPT_POLL);
            window.run_until_parked();
            let received = window.read(|cx| {
                history(cx).read(cx).records().any(|record| {
                    record.severity() == Severity::Error
                        && record.message().contains("agent_launch")
                })
            });
            if received {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "launch refusal must be an actionable error notification"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    const DAY: u64 = 86_400;

    #[test]
    fn agents_are_offered_most_used_first() {
        let used = usage(&[
            ("pi", 3, NOW - DAY),
            ("omp", 12, NOW - 2 * DAY),
            // Used a lot, but so long ago that it has decayed below Pi.
            ("kimi", 20, NOW - 200 * DAY),
        ]);
        let offered = by_frecency(
            [
                CLIAgent::Hermes,
                CLIAgent::Kimi,
                CLIAgent::Pi,
                CLIAgent::OhMyPi,
                CLIAgent::OpenCode,
            ],
            &used,
            NOW,
        );
        assert_eq!(
            offered,
            vec![
                CLIAgent::OhMyPi,
                CLIAgent::Pi,
                CLIAgent::Kimi,
                // Never used: they keep the order they were found in.
                CLIAgent::Hermes,
                CLIAgent::OpenCode,
            ]
        );
    }

    #[test]
    fn new_agent_tab_opens_the_most_recently_used_agent() {
        let offered = [CLIAgent::OhMyPi, CLIAgent::Pi, CLIAgent::Kimi];
        // OhMyPi is used more, but Pi was the last one run or launched.
        let used = usage(&[
            ("omp", 40, NOW - DAY),
            ("pi", 1, NOW - 60),
            ("hermes", 5, NOW),
        ]);
        assert_eq!(most_recent(&offered, &used), Some(CLIAgent::Pi));
        // Hermes was more recent still, but it is not offered here.
        // Nothing used yet: the first one offered.
        assert_eq!(
            most_recent(&offered, &HashMap::new()),
            Some(CLIAgent::OhMyPi)
        );
        assert_eq!(most_recent(&[], &used), None);
        // A launch that only stamped recency counts as the most recent.
        let launched = usage(&[("omp", 40, NOW - DAY), ("kimi", 0, NOW)]);
        assert_eq!(most_recent(&offered, &launched), Some(CLIAgent::Kimi));
    }

    #[test]
    fn saved_launch_args_survive_a_round_trip_through_the_command_line() {
        let run = argv(&[
            "/opt/homebrew/bin/omp",
            "--append-system-prompt",
            "be terse, don't guess",
            "--add-dir",
            "/Users/me/My Projects",
            "--model",
            "opus",
            "--resume",
            "abc-123",
        ]);
        let line = launch_line_to_save(CLIAgent::OhMyPi, &run).unwrap();
        assert_eq!(
            crate::ui::settings::arguments::split_shell_args(&line).unwrap(),
            argv(&[
                "omp",
                "--append-system-prompt",
                "be terse, don't guess",
                "--add-dir",
                "/Users/me/My Projects",
                "--model",
                "opus",
            ])
        );
        // And the saved line is recognised as the agent it launches.
        assert_eq!(
            CLIAgent::detect_from_command_with(&line, &HashMap::new()),
            Some(CLIAgent::OhMyPi)
        );
    }

    #[test]
    fn set_current_launch_args_as_default_writes_the_agent_launch_entry() {
        let mut cfg = Config::default();
        cfg.agent_launch
            .insert("OMP".to_string(), "omp --old".to_string());
        cfg.agent_launch
            .insert("pi".to_string(), "pi --model o3".to_string());
        let line = launch_line_to_save(
            CLIAgent::OhMyPi,
            &argv(&["omp", "--dangerously-skip-permissions", "--continue"]),
        )
        .unwrap();
        remember_launch_line(&mut cfg, CLIAgent::OhMyPi, line);

        let json: serde_json::Value = serde_json::to_value(&cfg.0).unwrap();
        assert_eq!(
            json["agent_launch"],
            serde_json::json!({
                "omp": "omp --dangerously-skip-permissions",
                "pi": "pi --model o3",
            })
        );
        assert_eq!(
            CLIAgent::OhMyPi.launch_command(&cfg.agent_launch),
            "omp --dangerously-skip-permissions"
        );
    }

    #[test]
    fn every_agent_has_a_bindable_launch_action() {
        for agent in CLIAgent::ALL {
            let name = launch_action_name(agent);
            assert_eq!(agent_for_launch_action(name), Some(agent), "{name}");
        }
        assert_eq!(agent_for_launch_action("LaunchAgent:nobody"), None);
        assert_eq!(agent_for_launch_action("NewAgentTab"), None);
    }

    #[test]
    fn only_agents_whose_launch_program_is_on_path_are_offered() {
        let dir = tempfile::TempDir::new().unwrap();
        for name in ["pi", "cc"] {
            let path = dir.path().join(name);
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let path = dir.path().as_os_str();
        assert_eq!(installed_on(path, &HashMap::new()), vec![CLIAgent::Pi]);
        // With an override, the override's program is what has to be there.
        let overrides: HashMap<String, String> = [
            ("omp".to_string(), "cc --fast".to_string()),
            ("pi".to_string(), "pi-nightly".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(installed_on(path, &overrides), vec![CLIAgent::OhMyPi]);
    }

    #[test]
    fn retired_launch_shortcuts_are_inert_and_supported_ones_still_resolve() {
        assert_eq!(agent_for_launch_action("LaunchAgent:claude"), None);
        assert_eq!(agent_for_launch_action("LaunchAgent:codex"), None);
        assert_eq!(
            agent_for_launch_action("LaunchAgent:omp"),
            Some(CLIAgent::OhMyPi)
        );
        assert_eq!(
            agent_for_launch_action("LaunchAgent:pi"),
            Some(CLIAgent::Pi)
        );
    }

    #[gpui_kit::test]
    fn remote_quick_launch_probes_installed_agents_via_host_resolve_executable(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use lyrel_core::host::{
            ContentLimits, ContentQuery, ContentResults, Entry, Host, Meta, Output, SearchHit,
            ShellInventory, WatchSub,
        };
        use lyrel_ui_base::host_ops::HostId;
        use lyrel_ui_base::host_registry::HostRegistry;
        use lyrel_ui_base::session::{RemoteRef, RemoteTarget, WindowView, WorkspaceId};
        use std::io;
        use std::path::{Path, PathBuf};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        struct RemoteAgentProbeHost {
            id: HostId,
        }

        impl Host for RemoteAgentProbeHost {
            fn id(&self) -> HostId {
                self.id
            }
            fn separator(&self) -> char {
                '/'
            }
            fn is_absolute(&self, p: &Path) -> bool {
                p.to_string_lossy().starts_with('/')
            }
            fn read_dir(&self, _dir: &Path, _root: Option<&Path>) -> io::Result<Vec<Entry>> {
                Ok(Vec::new())
            }
            fn stat(&self, _p: &Path) -> io::Result<Meta> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn read_file(&self, _p: &Path, _max_bytes: u64) -> io::Result<Vec<u8>> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
                Ok(p.to_path_buf())
            }
            fn search(
                &self,
                _roots: &[PathBuf],
                _query: &str,
                _limit: usize,
                _max_dirs: usize,
                _show_hidden: bool,
            ) -> io::Result<Vec<SearchHit>> {
                Ok(Vec::new())
            }
            fn search_content(
                &self,
                _roots: &[PathBuf],
                _query: &ContentQuery,
                _limits: &ContentLimits,
            ) -> io::Result<ContentResults> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn write_file(&self, _p: &Path, _bytes: &[u8]) -> io::Result<Meta> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn create_file_new(&self, _p: &Path) -> io::Result<()> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn create_dir(&self, _p: &Path, _recursive: bool) -> io::Result<()> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn remove(&self, _p: &Path, _recursive: bool) -> io::Result<()> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn repo_root(&self, _p: &Path) -> io::Result<Option<PathBuf>> {
                Ok(None)
            }
            fn git(&self, _cwd: &Path, _args: &[&str]) -> io::Result<Output> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn shells(&self) -> io::Result<ShellInventory> {
                Ok(ShellInventory::default())
            }
            fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
            }
            fn resolve_executable(&self, program: &str) -> io::Result<Option<PathBuf>> {
                match program {
                    "pi" | "omp" => Ok(Some(PathBuf::from(format!("/usr/local/bin/{program}")))),
                    _ => Ok(None),
                }
            }
        }

        let (app, mut window, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        let target = RemoteTarget::Alias {
            alias: "quick-launch-remote-529".into(),
        };
        let host_id = target.host_id();
        let remote_view = WindowView::on_remote(RemoteRef::new(target, WorkspaceId::new()));
        let window_workspace = remote_view.id;

        app.update_in(&mut window, |app, _window, cx| {
            let mut views = WorkspaceStore::all(cx).clone();
            views.views.push(remote_view);
            WorkspaceStore::install_for_test(cx, views);
            app.workspace = window_workspace;
            HostRegistry::insert(cx, Arc::new(RemoteAgentProbeHost { id: host_id }));
            app.refresh_shells(cx);
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            window.run_until_parked();
            let offered = window.read(|cx| app.read(cx).offered_agents(cx));
            if offered.contains(&CLIAgent::Pi) && offered.contains(&CLIAgent::OhMyPi) {
                assert_eq!(
                    offered.len(),
                    2,
                    "only probed remote agents should be listed"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected Quick Launch to discover remote agents via Host::resolve_executable, got: {offered:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
