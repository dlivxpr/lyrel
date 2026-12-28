# J07 Findings：Lyrel 实机与代码对账问题清单

## 确认需修复的问题

### `J07-F01`（高 · Windows `\\?\` 前缀在 `pty_manager` 元数据、`profile.cwd` 与 `ListFilter::matches` 残留）
- **位置**：`crates/lyrel-terminal-worker/src/pty_manager.rs:264`、`crates/lyrel-daemon/src/terminal_service.rs:1213-1220`、`crates/lyrel-daemon/src/ws_terminal_rpc.rs:37-46`
- **修复**：全链路统一 strip `\\?\` 前缀，确保 `ManagedTerminal.cwd`、fallback `profile.cwd` 及实时订阅过滤一致。

### `J07-F02`（高 · PowerShell `-NoLogo` 泄露给 `claude`/`codex`/`opencode` 显式命令，且默认终端强行选 Profile）
- **位置**：`crates/lyrel-daemon/src/terminal_profiles.rs:354-355`、`src/components/TerminalPane.tsx:605-617`
- **修复**：当显式传入 `command` 且 `args` 为空时不再继承 `profile.args`；默认新建终端不强行自动选中 `powershell` profile，保留 daemon 默认 Shell。

### `J07-F03`（高 · `<Terminal>` 视口随 `status()`/`activeTerminal()` 变更反复重建丢缓冲）
- **位置**：`src/components/TerminalPane.tsx:956-983`
- **修复**：使用 `computed(() => Boolean(activeTerminal()) || status() === "creating" || status() === "connecting")` 作为布尔门控，避免 `creating → connecting → ready` 或标题更新时重挂载 `<Terminal>`。

### `J07-F04`（高 · 路由附着 `initialTerminalId` 未命中时静默新建孤儿 PTY）
- **位置**：`src/components/WorkspaceScreen.tsx:1015-1028`、`src/components/TerminalPane.tsx:621-639`
- **修复**：已绑定 `tab.terminalId` 时传 `autoCreate={!tab.terminalId}`，且指定 `initialTerminalId` 时不静默 fallback 到 `createAndAttachTerminal()`。
