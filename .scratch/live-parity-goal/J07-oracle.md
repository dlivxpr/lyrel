# J07 Oracle：Terminal 全生命周期（默认 Shell/Profile、Windows 初始 CWD、切 Tab 不重建 PTY、附着回放）

## Paseo 基线（`paseo/` 源码）
- **默认 Shell**：`default-terminal-shell.ts:2-13` Windows 使用 `ComSpec || COMSPEC || cmd.exe`，POSIX 使用 `$SHELL || /bin/sh`；普通终端不强制绑定 Profile。
- **Windows 初始 CWD**：严禁携带 `\\?\` 逐字 UNC 前缀导致 `cmd.exe` 回退 `C:\Windows`。
- **Tab 保活与路由附着**：切换 Tab 不重建 PTY、不销毁屏幕缓冲；路由指定 `terminalId` 时附着已有 PTY 并回放缓冲输出，绝不静默多建 PTY。
