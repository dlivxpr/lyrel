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

Lyrel uses a three-layer runtime architecture: **clients** (`lyrel-app` desktop GUI and `lyrel` CLI) connect to **`lyrel-runtime`** (workspace authority, multiplexing, Inbox, and Host RPC), which supervises per-terminal **`lyrel-holder`** processes that own the PTYs. Closing a window or upgrading the app never interrupts your running shells.

- **Multimodal `Block` workspaces & multi-client roaming.** Workspaces organize terminals, code, Markdown, Content-Aware Diffs, documents, webviews, and plugin blocks on a shared canvas. Multiple windows or devices can attach to the same managed remote workspace simultaneously while keeping focus, scroll position, and unsaved drafts client-local. See [Core concepts](https://dlivxpr.github.io/lyrel/en/getting-started/concepts/).
- **`TSP v1` surfaces & Command Lenses.** In-band `TSP v1` lets terminal programs draw structured inline, screen, and flow surfaces anchored to logical lines; Command Lenses automatically fold simple command output into structured views with zero-copy switching back to raw terminal cells.
- **Content-Aware Diffs & Patch Approval Cards.** Review structural code changes side by side or approve agent-proposed file patches inline via baseline-fingerprinted Patch Approval Cards that verify the file has not changed on disk before applying once.
- **Agent Inbox, native status tracking & four-scope `lyrel mcp`.** Coding agents run directly in regular PTYs with external status tracking, session history, and resume support. Inter-agent coordination defaults to non-intrusive per-Block Inbox queues and a zero-port stdio `lyrel mcp` server governed by four explicit permission scopes (`read_status`, `deliver_inbox`, `mutate_workspace`, `inject_pty`). See [Coding agents](https://dlivxpr.github.io/lyrel/en/agents/overview/) and [CLI](https://dlivxpr.github.io/lyrel/en/cli/).
- **Declarative window layouts, Dual-Half `Luau` plugins & `--safe-mode`.** Customize top-level window slots with JSON layouts and sandboxed Dual-Half `Luau` plugins (`host.luau` + `window.luau`), with `--safe-mode` always available to fall back to the built-in default layout without overwriting user config.
- **Native remote development.** Built-in Rust SSH, SFTP, port forwarding, and [managed remote workspaces](https://dlivxpr.github.io/lyrel/en/remote/workspaces/) keep files, Git operations, and terminal holders on the remote host.

## Installation

Download a stable build and its `checksums.txt` from [GitHub Releases](https://github.com/dlivxpr/lyrel/releases).

| Platform | What to use | Notes |
| --- | --- | --- |
| **macOS** (Apple Silicon) | `…-macos-arm64.dmg` | Requires macOS 15+. No Intel build. Check the release notes for signing and notarization status. |
| **Windows** (x86_64) | `…-setup.exe` or portable ZIP | Unsigned. The side-panel browser and draw.io require the system WebView2 Runtime. |
| **Linux** | `lyrel-runtime` / `lyrel-holder` / `lyrel` CLI | Headless only. Linux can host managed remote workspaces over SSH; there is no desktop GUI. |

**Keep-alive upgrades & `v0.5.x` migration.** On Windows, Lyrel installs versioned runtime helpers under `runtime/{version}/` so in-place upgrades can hand off active `lyrel-holder` terminals without killing running jobs (and drain direct SSH sessions cleanly in the previous runtime). Upgrading from `v0.5.x` automatically performs a read-only forward migration of existing configuration and data directories into the canonical `lyrel` (or portable `data`) layout.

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
