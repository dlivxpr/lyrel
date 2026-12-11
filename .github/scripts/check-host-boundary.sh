#!/usr/bin/env bash
#
# The GUI must not touch the filesystem or git directly.
#
# Once a workspace can live on a remote machine, a path held by desktop UI or
# terminal code is not necessarily a path on *this* box, and `std::path`'s
# fs-backed APIs quietly answer for the wrong machine:
# `canonicalize` walks the local filesystem, `is_absolute` says `false` for
# `/home/me` on Windows, `read_dir` lists the client's disk. Everything that may
# be looking at a workspace path has to go through `lyrel-ui-base`'s host_ops /
# the `Host` trait, which routes to the local disk or the far side as
# appropriate.
#
# This script enforces that. It is deliberately *not* the raw grep from the
# contract: run bare, that grep reports 42 hits on a clean tree — not one of them
# git, all of them modules whose paths are local by construction — and a guard
# that always fails is a guard everyone learns to ignore. Two things fix it:
#
#   1. Test-only modules (including external descendants) are excluded without
#      truncating any production suffix in their declaring file.
#   2. An explicit allowlist, keyed on (file, pattern) rather than whole files, so
#      a module exempted for its `.is_absolute()` still trips on a new
#      `std::fs::`. Every entry carries the reason its paths cannot be remote.
#
# Adding an entry is a deliberate act: if the path could ever be a workspace
# path, the answer is `Host`, not an allowlist line.
#
# Usage: bash .github/scripts/check-host-boundary.sh
# Exit 0 = clean, 1 = violations (printed to stderr).

set -euo pipefail

cd "$(dirname "$0")/../.."

# Allowlist entries are `<path>|<literal pattern>`, one per line. `<path>|*`
# exempts a file wholesale (used only for the boundary module itself). The
# pattern side is matched as a plain substring of the offending line.
ALLOW=$(
    cat <<'EOF'
# The host boundary itself: every routed filesystem call lands here by design.
crates/lyrel-ui-base/src/host_ops.rs|*

# Themes and presets are app-owned files under the local config dir
# (`themes_dir()`), never a workspace path — a remote workspace does not carry
# the user's color schemes with it.
crates/lyrel-ui-base/src/presets.rs|std::fs::
crates/lyrel-ui-base/src/presets.rs|.is_absolute()

# The editor's record of which files each tab had open is app state under the
# local config dir, like the themes above — not a file in any workspace.
crates/lyrel-workbench-editor/src/editor_session.rs|std::fs::read

# EPUB 章节与全书索引只打开 host.open_read 已复制出的 NamedTempFile；
# 阅读记录只在本机 config_path("reader-state") 下，Host/path 仅用于记录键。
# 保留逐调用模式，不能豁免此模块对未来工作区路径的其它本机操作。
crates/lyrel-workbench-editor/src/code_editor/book_document.rs|std::fs::File::open(&temp)
crates/lyrel-workbench-editor/src/code_editor/book_document.rs|std::fs::File::open(&path)
crates/lyrel-workbench-editor/src/code_editor/book_document.rs|std::fs::read(path)
crates/lyrel-workbench-editor/src/code_editor/book_document.rs|std::fs::create_dir_all(parent)

# draw.io 的 WebView2 profile 只由 private_data_dir() 在本机 temp_dir() 下
# 用 128-bit 随机名称创建；Host::start 不接收工作区路径，Drop 仅清理该 profile。
# 仅放行已核对的两个调用，不豁免模块中的其它文件系统操作。
crates/lyrel-workbench-editor/src/code_editor/drawio_engine/surface.rs|std::fs::create_dir_all(&path)
crates/lyrel-workbench-editor/src/code_editor/drawio_engine/surface.rs|std::fs::remove_dir_all(&self.data_dir)

# 通知收件箱仅使用本机 config_dir_path()/notifications.json；来源中的
# Host/workspace/pane 仅为导航元数据，绝不作为文件系统路径。
crates/lyrel-ui-base/src/notification_history.rs|std::fs::read
crates/lyrel-ui-base/src/notification_history.rs|std::fs::create_dir_all

# Reading a private key off *this* machine to hash it into a keychain account
# (`core::keychain`). The key is the client's credential; the far side never
# sees the file, only the resulting auth.
src/ui/ssh_prompt.rs|std::fs::read
src/ui/ssh_connect.rs|std::fs::read
src/ui/settings/ssh.rs|std::fs::metadata(p)
src/ui/settings/ssh.rs|std::fs::read(&path)
src/ui/settings/ssh.rs|std::fs::read(expand_tilde(key_path))

# Opening the app-owned local themes folder (`presets::themes_dir()`) and
# persisting app-owned statistics settings (`config_dir_path()/statistics-settings.json`)
# strictly target this machine's local config dir, never a workspace path.
src/ui/settings/appearance.rs|std::fs::create_dir_all(&dir)
src/ui/settings/statistics.rs|std::fs::read(&path)

# Desktop SSH client config starts at the local ~/.ssh/config; Include paths
# resolve relative to those client files, never to a workspace or remote home.
crates/lyrel-ui-base/src/ssh_config.rs|pattern.is_absolute()
crates/lyrel-ui-base/src/ssh_config.rs|std::fs::read_dir(parent)
crates/lyrel-ui-base/src/ssh_config.rs|std::fs::metadata(&path)
crates/lyrel-ui-base/src/ssh_config.rs|std::fs::read_to_string(&path)

# Opening a path scraped out of terminal output resolves it against the local
# cwd — a local-pane affordance; `resolve_existing_path` declines when there is
# no local cwd.
crates/lyrel-terminal/src/search.rs|.is_absolute()

# Clipboard-image paste stages the bytes into the OS temp dir so an agent TUI
# can be handed a path. Always `std::env::temp_dir()` on this machine.
crates/lyrel-terminal/src/clipboard.rs|std::fs::create_dir_all
crates/lyrel-terminal/src/clipboard.rs|std::fs::write

# Toast branding (Windows-only `aumid`): compares and creates paths under the
# per-user Start Menu / the current executable's directory on this machine —
# never a workspace or remote path.
crates/lyrel-terminal/src/aumid.rs|.canonicalize()
crates/lyrel-terminal/src/aumid.rs|std::fs::create_dir_all

# Asking whether a file would be *launched* rather than shown before handing it
# to the desktop opener. Only reachable behind `host_id.is_local()` — a path on
# another machine takes the earlier arm and never gets here.
crates/lyrel-workbench-editor/src/code_editor.rs|std::fs::metadata

# The code editor's language servers run on this machine and only ever take a
# local buffer: `OpenFile::local` refuses anything whose host is not local, so
# every path `ui::lsp` holds is on this disk. It reads files a server points
# into that are not open (to measure a column, to apply a rename to disk),
# looks for project markers above a file (`Cargo.toml`, `package.json`, …),
# and checks a server binary is executable. A remote workspace gets language
# servers by running them over there, not by routing these reads.
crates/lyrel-workbench-editor/src/lsp/editor.rs|std::fs::read_to_string
crates/lyrel-workbench-editor/src/lsp/locations.rs|std::fs::read_to_string
crates/lyrel-workbench-editor/src/lsp/mod.rs|std::fs::read_to_string
crates/lyrel-workbench-editor/src/lsp/servers.rs|std::fs::metadata
crates/lyrel-workbench-editor/src/lsp/servers.rs|std::fs::read_to_string
# The Windows helper source is a fixed child of current_exe's installation
# directory. Destinations live in the local Runtime state cache and its tempdir.
src/ui/terminal_view/connection.rs|std::fs::create_dir_all(&cache)
src/ui/terminal_view/connection.rs|std::fs::copy(source, &destination)
src/ui/terminal_view/connection.rs|std::fs::File::open(&destination)
src/ui/terminal_view/connection.rs|std::fs::create_dir_all(&destination)
src/ui/terminal_view/connection.rs|std::fs::read(conpty.join(name))
src/ui/terminal_view/connection.rs|std::fs::write(destination.join(name), bytes)
src/ui/terminal_view/connection.rs|std::fs::rename(staged.path(), &target)
# The native transport gate reads only its disposable, local fixture manifest and draft.
src/ui/terminal_view/transport_gate.rs|use std::fs::File;
src/ui/terminal_view/transport_gate.rs|std::fs::read(&fixture.draft)
src/ui/terminal_view/transport_gate.rs|std::fs::read(&draft)

# Declarative shell layouts (`<config_dir>/layouts/*.json`), safe-mode recovery
# state (`<config_dir>/recovery-state.json`), and local `--shot --out <path>`
# PNG capture belong strictly to this desktop app's local config/CLI paths,
# never to a remote or local workspace tree.
src/ui/shell_layout.rs|std::fs::read_to_string(&candidate)
src/ui/shell_layout.rs|std::fs::read_to_string(&as_path)
src/ui/shell_layout.rs|std::fs::read_dir(&layouts_dir)
src/ui/shell_layout.rs|std::fs::create_dir_all(config_dir)
src/ui/shell_layout.rs|std::fs::write(&path, json)
src/ui/shell_layout.rs|std::fs::create_dir_all(parent)
src/ui/shell_layout.rs|std::fs::metadata(&opts.out)

# LSP fixtures are excluded through their actual cfg(test) module declaration.
EOF
)

# Module traversal and the scan-root policy live in host-boundary.cjs — this
# script only supplies the allowlist, so the roots cannot drift apart into two
# lists. The scanner fails loudly (exit 2) when a required root has moved out
# from under us, and refuses implausibly small scan sets.
export HOST_BOUNDARY_ALLOW="$ALLOW"
node .github/scripts/host-boundary.cjs

