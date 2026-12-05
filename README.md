<div align="center">

<img src="assets/app-icon.svg" alt="lyrel" width="84" height="84" />

# lyrel

English · [简体中文](README.zh-CN.md)

**Close the window. Keep your work running.**

A desktop terminal workbench built with Rust and GPUI Kit, with persistent sessions, remote workspaces, and support for coding agents in their native terminal interfaces.

<p>
  <a href="https://dlivxpr.github.io/lyrel/en/"><strong>Documentation</strong></a> ·
  <a href="https://github.com/dlivxpr/lyrel/releases"><strong>Download Lyrel</strong></a> ·
  <a href="https://github.com/dlivxpr/lyrel/issues"><strong>Report an issue</strong></a>
</p>

[![Latest release](https://img.shields.io/github/v/release/dlivxpr/lyrel?label=version&color=1F6BF0)](https://github.com/dlivxpr/lyrel/releases/latest)
[![Docs](https://img.shields.io/badge/docs-GitHub%20Pages-1F6BF0)](https://dlivxpr.github.io/lyrel/en/)
[![Desktop](https://img.shields.io/badge/desktop-macOS%20%C2%B7%20Windows-56565C)](https://dlivxpr.github.io/lyrel/en/getting-started/installation/)
[![License](https://img.shields.io/badge/license-Apache--2.0-56565C)](LICENSE)

</div>

---

## What you can do

The desktop app and the `lyrel` CLI connect to the same **Session Daemon**. The daemon owns the shells and panes, so closing the window doesn't stop your work.

- **Pick up where you left off.** Builds, SSH connections, and coding agents keep running. Reopen Lyrel to reattach to the same panes. See [Core concepts](https://dlivxpr.github.io/lyrel/en/getting-started/concepts/).
- **See which agent needs you.** Lyrel groups panes by repository, shows their status, and notifies you when an agent needs input. It can resume supported sessions without wrapping the agent's own TUI. See [Coding agents](https://dlivxpr.github.io/lyrel/en/agents/overview/).
- **Work on a remote machine.** Use the built-in Rust SSH stack to configure hosts, browse files over SFTP, and forward ports. In a [remote workspace](https://dlivxpr.github.io/lyrel/en/remote/workspaces/), files, Git operations, and panes stay on the remote host.
- **Edit alongside the terminal.** Use history suggestions, annotated Tab completions, multiline input, tabs, splits, and Search Everywhere (`⌘P` / `Ctrl+P`). The side panel gives you a file tree, Git changes, content-aware diffs, worktrees, and a native Markdown editor.
- **Drive panes from scripts.** Open a pane, send input, capture its screen, or wait for a state change with the [`lyrel` CLI](https://dlivxpr.github.io/lyrel/en/cli/).

## Installation

Download a stable build and its `checksums.txt` from [GitHub Releases](https://github.com/dlivxpr/lyrel/releases).

| Platform | What to use | Notes |
| --- | --- | --- |
| **macOS** (Apple Silicon) | `…-macos-arm64.dmg` | Requires macOS 15+. No Intel build. Check the release notes for signing and notarization status. |
| **Windows** (x86_64) | `…-setup.exe` or portable ZIP | Unsigned. The side-panel browser and draw.io require the system WebView2 Runtime. |
| **Linux** | `lyrel-server` / `lyrel` CLI | Headless only. Linux can host remote workspaces over SSH; there is no desktop GUI. |

**Upgrading from v0.5.x on Windows.** The in-app update and installer replacement stop the legacy daemon and end its running terminals. To keep a job running, extract the portable ZIP to a separate folder or run `setup.exe /SIDE-BY-SIDE=1`. Keep the old copy installed. In Next, use **File → Legacy sessions** to see a surviving terminal, then choose **Take control** to type in it. For a legacy installation using its own `data` folder, set `LYREL_LEGACY_DIR` to that folder before launching Next.

See the [installation guide](https://dlivxpr.github.io/lyrel/en/getting-started/installation/) for setup and permissions, or [build Lyrel from source](https://dlivxpr.github.io/lyrel/en/developers/building/).

## Supported coding agents

Agents run directly in a regular PTY and keep their own interface:

| Agent | Command |
| --- | --- |
| **omp** (Oh My Pi) | `omp` |
| **Kimi Code** | `kimi` |
| **pi** | `pi` |
| **OpenCode 2.x** | `opencode`, `opencode2` |
| **Hermes** | `hermes` |
| **Antigravity CLI** | `agy` |

See the [agent overview](https://dlivxpr.github.io/lyrel/en/agents/overview/) and [session guide](https://dlivxpr.github.io/lyrel/en/agents/sessions/) for status tracking, notifications, history, and which sessions can be resumed.

## Documentation and agent skill

The documentation is available in [English](https://dlivxpr.github.io/lyrel/en/) and [简体中文](https://dlivxpr.github.io/lyrel/). Its source lives in [`website/`](website/).

- [Guide](https://dlivxpr.github.io/lyrel/en/guide/) — installation, concepts, windows, the terminal, agents, remote development, and Git
- [CLI](https://dlivxpr.github.io/lyrel/en/cli/) — commands, reference, and the agent skill
- [Reference](https://dlivxpr.github.io/lyrel/en/reference/) — `config.json`, keyboard shortcuts, shell integration, updates, and troubleshooting
- [Developers](https://dlivxpr.github.io/lyrel/en/developers/) — architecture, builds, tests, protocols, and contributing

To install or update the [Lyrel CLI skill](skills/lyrel/SKILL.md) for a coding agent that supports skills:

```sh
npx skills add dlivxpr/lyrel    # install
npx skills update lyrel         # update
```

---

Built with [GPUI Kit](https://gpui-kit.com/) and [`rio-vt`](https://crates.io/crates/rio-vt) · [Apache-2.0](LICENSE) · [Changelog](CHANGELOG.md) · [Privacy](PRIVACY.md)

Lyrel is developed independently from the Apache-2.0 terminal source of [l0ng-ai/tty7](https://github.com/l0ng-ai/tty7). Copyright 2026 l0ng-ai and upstream and third-party license notices are retained.
