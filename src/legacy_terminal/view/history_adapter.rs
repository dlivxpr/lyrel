//! Host-aware history loading and reverse-search presentation.
//! TerminalHistory owns scope/cache/navigation/search and persistence decisions;
//! this adapter schedules Host reads and applies only accepted load results.

use super::prompt::menu_layout;
use super::*;
use crate::legacy_terminal::history_session::{PromptHistory, unix_now};
use crate::legacy_terminal::sftp_client::SftpClient;

const MAX_HISTORY_BYTES: u64 = 4 << 20;

impl TerminalView {
    pub fn desired_history_scope(&self) -> crate::legacy_terminal::history::Scope {
        if let Some(ctx) = self.remote_context() {
            return crate::legacy_terminal::history::Scope::remote(&ctx.target);
        }
        if !self.host_id.is_local() {
            return crate::legacy_terminal::history::Scope::remote(&format!("host-{:016x}", self.host_id.0));
        }
        crate::legacy_terminal::history::Scope::Local
    }

    pub fn history_prompt(&self) -> PromptHistory {
        PromptHistory::new(
            self.terminal.prompt_seq(),
            self.terminal.at_prompt(),
            self.terminal.last_exit_code(),
        )
    }

    pub fn follow_history_scope(&mut self, cx: &mut Context<Self>) {
        let scope = self.desired_history_scope();
        let load = self
            .history
            .change_scope(scope, self.host_id, self.history_prompt());
        self.follow_pane_history_seed(cx);
        let Some(load) = load else {
            self.follow_native_history_seed(cx);
            return;
        };
        self.native_history_seed_pending = false;
        cx.notify();
        let shell_files = self.remote_shell_history_sources(cx);
        let wsl_fallback = shell_files
            .is_empty()
            .then(|| self.local_wsl_history_fallback(cx))
            .flatten();
        let loading = load.scope().clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_spawn(async move {
                    let mut sources = shell_files;
                    if sources.is_empty()
                        && let Some((host, distro)) = wsl_fallback
                    {
                        sources = discover_wsl_shell_history_sources(host, &distro);
                    }
                    let files = sources
                        .into_iter()
                        .filter_map(|(host, path)| {
                            // The name comes along: it is what tells the loader
                            // which shell's format the bytes are in.
                            let name = path.file_name()?.to_string_lossy().into_owned();
                            Some((name, host.read_file(&path, MAX_HISTORY_BYTES).ok()?))
                        })
                        .collect();
                    crate::legacy_terminal::history::load_with_shell_files(&loading, files)
                })
                .await;
            this.update(cx, |view, cx| {
                if view.history.accept_load(load, view.host_id, loaded) {
                    view.native_history_seed_pending =
                        view.remote_context().is_some_and(|context| {
                            context.kind == lyrel_core::daemon::protocol::RemoteKind::NativeSsh
                        });
                    view.follow_native_history_seed(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn follow_native_history_seed(&mut self, cx: &mut Context<Self>) {
        if !self.native_history_seed_pending
            || !matches!(
                self.ssh_phase(),
                Some(lyrel_core::daemon::protocol::SshPhase::Connected)
            )
        {
            return;
        }
        self.native_history_seed_pending = false;
        let load = self.history.seed_load();
        let route = crate::legacy_terminal::route::SftpRoute::new(self.pane_id, self.workspace.clone());
        cx.spawn(async move |this, cx| {
            let seed = cx
                .background_spawn(async move { native_shell_history_seed(&route) })
                .await;
            this.update(cx, |view, cx| {
                if view.history.accept_seed(load, view.host_id, seed) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn follow_pane_history_seed(&mut self, cx: &mut Context<Self>) {
        let owner = (self.host_id, self.pane_id);
        if !cx.global::<Config>().per_pane_history
            || self.remote_context().is_some()
            || !self.terminal.at_prompt()
            || self.pane_history_seed == Some(owner)
        {
            return;
        }
        let Some(host) = self.host(cx) else {
            return;
        };
        if !host.is_connected() {
            return;
        }
        let path = if self.host_id.is_local() {
            let Some(path) = lyrel_core::daemon::history::path_for(self.pane_id) else {
                return;
            };
            path
        } else {
            let Some(home) = lyrel_ui_base::desktop_lookups::home_for_host(cx, self.host_id) else {
                return;
            };
            remote_pane_history_path(host.as_ref(), &home, self.pane_id)
        };
        // The shell finished the seed before reporting this prompt. Read only
        // its private file, never another pane or the mutable .origin path.
        let program = self.pane_shell_program(cx);
        let name = match program
            .as_deref()
            .and_then(|program| std::path::Path::new(program).file_stem()?.to_str())
        {
            Some("zsh") => ".zsh_history",
            Some("bash") => ".bash_history",
            _ => "pane-history",
        };
        let load = self.history.seed_load();
        self.pane_history_seed = Some(owner);
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |host| {
                host.read_file(&path, MAX_HISTORY_BYTES)
                    .ok()
                    .map(|bytes| crate::legacy_terminal::history::from_shell_file(name, &bytes))
            },
            move |view, seed, cx| {
                if view.pane_history_seed != Some(owner) {
                    return;
                }
                if (view.host_id, view.pane_id) != owner {
                    view.pane_history_seed = None;
                    return;
                }
                let Some(seed) = seed else { return };
                if view.remote_context().is_some()
                    || !view.history.accept_seed(load, view.host_id, seed)
                {
                    view.pane_history_seed = None;
                    return;
                }
                cx.notify();
            },
        );
    }

    pub fn remote_shell_history_sources(
        &self,
        cx: &mut Context<Self>,
    ) -> Vec<(lyrel_ui_base::host_ops::SharedHost, std::path::PathBuf)> {
        if self.history.scope().is_local() {
            return Vec::new();
        }
        if self.host_id.is_local() {
            let Some(ctx) = self.remote_context() else {
                return Vec::new();
            };
            if ctx.kind != lyrel_core::daemon::protocol::RemoteKind::Wsl {
                return Vec::new();
            }
            let Some(home) = wsl_home_from_cwd(self.cwd().as_deref()) else {
                return Vec::new();
            };
            let Some(host) = self.host(cx) else {
                return Vec::new();
            };
            if !host.is_connected() {
                return Vec::new();
            }
            return wsl_shell_history_sources(&host, &ctx.target, &home);
        }
        // The Host reaches the workspace machine's home directory and nothing
        // beyond it. A pane that has ssh'ed onward from there (remote_context)
        // is scoped to the *inner* target, and seeding that scope from the
        // workspace host's ~/.zsh_history would offer commands from the wrong
        // box — the exact confusion scoping exists to prevent. Those panes
        // start from what lyrel recorded for the inner target, like bare ssh.
        if self.remote_context().is_some() {
            return Vec::new();
        }
        let Some(host) = self.host(cx) else {
            return Vec::new();
        };
        if !host.is_connected() {
            return Vec::new();
        }
        let Some(home) = lyrel_ui_base::desktop_lookups::home_for_host(cx, self.host_id) else {
            return Vec::new();
        };
        crate::legacy_terminal::history::shell_history_names()
            .into_iter()
            .map(|name| (std::sync::Arc::clone(&host), host.join(&home, name)))
            .collect()
    }

    fn local_wsl_history_fallback(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(lyrel_ui_base::host_ops::SharedHost, String)> {
        if self.history.scope().is_local() || !self.host_id.is_local() {
            return None;
        }
        let ctx = self.remote_context()?;
        if ctx.kind != lyrel_core::daemon::protocol::RemoteKind::Wsl {
            return None;
        }
        let host = self.host(cx)?;
        if !host.is_connected() {
            return None;
        }
        Some((host, ctx.target))
    }

    pub fn flush_pending_history(&mut self) {
        self.history.flush_pending(self.history_prompt());
    }

    pub fn render_reverse_search_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let rs = self.history.search()?;
        let matches = rs.matches();
        if matches.is_empty() {
            return None;
        }
        let (srow, _) = self.frame.cursor?;

        const MAX_ROWS: usize = 10;
        let (total_rows, total_cols) = (self.frame.rows, self.frame.cols);
        let (place_above, visible, first) =
            menu_layout(total_rows, srow, matches.len(), rs.selected(), MAX_ROWS);
        let hidden_above = first;
        let hidden_below = matches.len() - first - visible;

        let theme = cx.theme();
        let lh = self.line_height;
        let now = unix_now();
        let row = |i: usize| {
            let m = &matches[i];
            let line = self.history.entries()[m.index].as_str();
            let selected = rs.selected() == i;
            let base = if selected {
                theme.foreground
            } else {
                theme.muted_foreground
            };

            let spans: Vec<gpui_kit::AnyElement> = highlight_runs(line, &m.positions)
                .into_iter()
                .map(|(run, hit)| {
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(if hit { theme.blue } else { base })
                        .child(run)
                        .into_any_element()
                })
                .collect();

            let meta = self.history.metadata(line);
            let failed = meta.and_then(|em| em.exit).filter(|&e| e != 0);
            let ago = meta
                .and_then(|em| em.ts)
                .map(|ts| crate::legacy_terminal::history::format_ago(now, ts));

            div()
                .h(lh)
                .flex()
                .items_center()
                .gap_1p5()
                .px_2()
                .whitespace_nowrap()
                .when(selected, |d| d.bg(theme.list_active))
                .child(div().flex_1().flex().overflow_hidden().children(spans))
                .when_some(failed, |d, code| {
                    d.child(
                        div()
                            .flex_none()
                            .text_color(theme.red)
                            .child(format!("✗ {code}")),
                    )
                })
                .when_some(ago, |d, ago| {
                    d.child(
                        div()
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(ago),
                    )
                })
                .into_any_element()
        };
        let rows: Vec<gpui_kit::AnyElement> = (first..first + visible).map(row).collect();

        let footer = |n: usize, label: String| {
            (n > 0).then(|| {
                div()
                    .h(lh)
                    .flex()
                    .items_center()
                    .px_2()
                    .text_color(theme.muted_foreground)
                    .child(label)
                    .into_any_element()
            })
        };
        let footer_lines = (hidden_above > 0) as usize + (hidden_below > 0) as usize;
        let line_count = visible + footer_lines;
        let menu_h = lh * (line_count as f32) + px(10.);

        let gap = px(6.);
        let grid_w = self.cell_width * (total_cols as f32);
        let menu_w = if grid_w < px(720.) { grid_w } else { px(720.) };
        let y = if place_above {
            px(GRID_PAD_Y) + lh * (srow as f32) - menu_h - gap
        } else {
            px(GRID_PAD_Y) + lh * ((srow + 1) as f32) + gap
        };

        Some(
            div()
                .absolute()
                .left(px(GRID_PAD_X))
                .top(y)
                // Same fall-through as the completion menu (#541): a bare div
                // inserts no hitbox, so a click on a history row landed on the
                // grid beneath it.
                .occlude()
                .flex()
                .flex_col()
                .py_1()
                .w(menu_w)
                .overflow_hidden()
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .rounded(px(6.))
                .font_family(self.font.family.clone())
                .text_size(self.font_size)
                .text_color(theme.muted_foreground)
                .children(footer(hidden_above, format!("↑ {hidden_above} more")))
                .children(rows)
                .children(footer(hidden_below, format!("↓ {hidden_below} more"))),
        )
    }
}

fn remote_pane_history_path(
    host: &dyn lyrel_core::host::Host,
    home: &std::path::Path,
    pane_id: u64,
) -> std::path::PathBuf {
    let config_dir = if host.separator() == '\\' {
        let app_data = host.join(home, "AppData");
        let roaming = host.join(&app_data, "Roaming");
        host.join(&roaming, "lyrel")
    } else {
        let dot_config = host.join(home, ".config");
        host.join(&dot_config, "lyrel")
    };
    let history_dir = host.join(&config_dir, "history");
    host.join(&history_dir, &format!("pane-{pane_id}"))
}

fn wsl_home_from_cwd(cwd: Option<&std::path::Path>) -> Option<String> {
    let raw = cwd?.to_string_lossy();
    if let Some(rest) = raw.strip_prefix("/home/") {
        let user = rest.split('/').next().unwrap_or_default();
        if !user.is_empty() {
            return Some(format!("/home/{user}"));
        }
    }
    if raw == "/root" || raw.starts_with("/root/") {
        return Some("/root".to_string());
    }
    None
}

fn wsl_shell_history_sources(
    host: &lyrel_ui_base::host_ops::SharedHost,
    distro: &str,
    posix_home: &str,
) -> Vec<(lyrel_ui_base::host_ops::SharedHost, std::path::PathBuf)> {
    crate::legacy_terminal::history::shell_history_names()
        .into_iter()
        .filter_map(|name| {
            let posix = format!("{}/{name}", posix_home.trim_end_matches('/'));
            let path = wsl_share_path(distro, &posix)?;
            Some((std::sync::Arc::clone(host), path))
        })
        .collect()
}

fn discover_wsl_shell_history_sources(
    host: lyrel_ui_base::host_ops::SharedHost,
    distro: &str,
) -> Vec<(lyrel_ui_base::host_ops::SharedHost, std::path::PathBuf)> {
    if let Some(home_root) = wsl_share_path(distro, "/home")
        && let Ok(entries) = host.read_dir(&home_root, None)
    {
        let mut users: Vec<String> = entries
            .into_iter()
            .filter(|entry| entry.is_dir && !entry.name.starts_with('.'))
            .map(|entry| entry.name)
            .collect();
        if users.len() == 1 {
            let user = users.remove(0);
            return wsl_shell_history_sources(&host, distro, &format!("/home/{user}"));
        }
    }
    wsl_shell_history_sources(&host, distro, "/root")
}

// 0ef08cf: a native shell channel owns its SSH/SFTP connection even while
// its desktop HostId is local. Never substitute the workspace Host here.
fn native_shell_history_seed(route: &crate::legacy_terminal::route::SftpRoute) -> crate::legacy_terminal::history::History {
    use lyrel_core::daemon::protocol::{SftpOp, SftpOpResult};
    let home = match SftpClient::op(route, SftpOp::Realpath { path: ".".into() }) {
        SftpOpResult::Link(home) => home,
        _ => return crate::legacy_terminal::history::History::default(),
    };
    let mut seed = crate::legacy_terminal::history::History::default();
    for relative in crate::legacy_terminal::history::shell_history_names() {
        let path = lyrel_core::daemon::ssh::sftp::remote_join(&home, relative);
        if let SftpOpResult::File { bytes, .. } = SftpClient::op(
            route,
            SftpOp::ReadFile {
                path,
                max_bytes: MAX_HISTORY_BYTES,
            },
        ) {
            seed.prepend_seed(crate::legacy_terminal::history::from_shell_file(
                &lyrel_core::daemon::ssh::sftp::remote_basename(relative),
                &bytes,
            ));
        }
    }
    seed
}

#[cfg(test)]
mod consumer_tests {
    use super::*;
    use crate::legacy_terminal::view::test_support::*;
    use gpui_kit::TestAppContext;
    use lyrel_core::daemon::protocol::DaemonMsg;
    mod history_scope_consumer_tests {
        include!("../history_scope_consumer_tests.rs");
    }
    mod history_navigation_consumer_tests {
        include!("../history_navigation_consumer_tests.rs");
    }
    mod history_last_word_consumer_tests {
        include!("../history_last_word_consumer_tests.rs");
    }
    mod history_ghost_consumer_tests {
        include!("../history_ghost_consumer_tests.rs");
    }
}
/// A history entry drawn on a one-line row, with its line breaks folded to a
/// visible stand-in.
///
/// gpui breaks text on `\n` whatever `white_space` says, so an entry carrying
/// one paints its tail over whatever sits below it. Entries do carry them: a
/// command composed in the inline editor keeps its newlines in the in-session
/// list, even though `history::append` refuses to write them to disk. Folding
/// is one char for one char so a fuzzy matcher's positions still address the
/// same characters.
pub fn one_line_char(c: char) -> char {
    match c {
        '\n' => '↵',
        c if c.is_control() => ' ',
        c => c,
    }
}

pub fn one_line(text: &str) -> String {
    text.chars().map(one_line_char).collect()
}

/// Split `line` into consecutive runs of matched / unmatched characters, each
/// one folded onto a single line by `one_line_char`. `positions` is ascending.
fn highlight_runs(line: &str, positions: &[usize]) -> Vec<(String, bool)> {
    let mut runs: Vec<(String, bool)> = Vec::new();
    let mut pos = positions.iter().copied().peekable();
    for (ci, ch) in line.chars().enumerate() {
        let hit = pos.next_if_eq(&ci).is_some();
        let ch = one_line_char(ch);
        match runs.last_mut() {
            Some((run, run_hit)) if *run_hit == hit => run.push(ch),
            _ => runs.push((ch.to_string(), hit)),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_multiline_entry_draws_on_one_menu_row() {
        // A command composed in the inline editor keeps its newlines in the
        // in-session history. Left alone, gpui breaks the row's text on them
        // and the tail paints over every row below it.
        let line = "curl 'http://x' \\\n  -H 'accept: */*' \\\n  -H 'pragma: no-cache'";
        let runs = highlight_runs(line, &[0, 1, 2, 3]);
        let drawn: String = runs.iter().map(|(run, _)| run.as_str()).collect();
        assert!(
            !drawn.contains('\n'),
            "no run carries a line break: {drawn}"
        );
        assert_eq!(drawn.chars().count(), line.chars().count());
        assert_eq!(drawn.matches('↵').count(), 2);
        assert_eq!(
            runs.first().map(|(r, hit)| (r.as_str(), *hit)),
            Some(("curl", true))
        );
        assert!(runs[1..].iter().all(|(_, hit)| !hit));
    }

    #[test]
    fn highlight_runs_alternate_on_the_matched_characters() {
        let runs = highlight_runs("git status", &[0, 4, 5]);
        let shape: Vec<(&str, bool)> = runs.iter().map(|(r, h)| (r.as_str(), *h)).collect();
        assert_eq!(
            shape,
            [("g", true), ("it ", false), ("st", true), ("atus", false)]
        );
        assert!(highlight_runs("", &[]).is_empty());
    }
}
