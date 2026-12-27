# 11: 跨端 Terminal 面板全链路（lyrel-native 二进制槽位、共享 UI Terminal 封装、尺寸仲裁与移动辅助键栏）

**What to build:** 在 Desktop 与 Mobile 工作区中交付可交互的持久化 **Terminal** **Tab** / **Side pane**，打通二进制流式收发、分片回放、终端内查找、路径/URL 链接点击、拖放路径转义、双端尺寸仲裁、`!terminal` 快捷键隔离与移动端辅助键栏。

**Blocked by:** 09: lyrel-daemon Terminal 编排、二进制帧多路复用、Terminal Profiles 与 Fail-Open Shell Agent Hooks

**Status:** resolved

- [x] 实施终端 UI 前先在 `DESIGN.md` Motion Inventory 增补 **Terminal Pane** 状态变化条目（覆盖 `cursorBlink` 的 `reduceMotion` 降级、终端查找栏显现过渡、移动端辅助键栏进出，标记为待 Slice 2 核销）。
- [x] 在 `lyrel-native` 实现单写者 `0x01`–`0x08` 二进制终端槽位流式桥接、`64 KiB` 分片回放重组、`Resize (0x03)` `intent: "claim" | "update"` 编码与 `HostApi` 终端方法（含 **Terminal profiles**、重命名、关闭与捕获），Web 侧 `wasm32` 编译干净无 panic。
- [x] 遵守 `DESIGN.md` 三条红线，在共享 UI 层 1:1 封装 `nsh/base` `Terminal` 控件（`sendComposing = false` 保护字符级 IME、`palette` 全部映射自语义 Token、`cursorBlink` 遵循 `!reduceMotion()`、完整无障碍标签）；业务面板严禁直接导入 `nsh/base` 控件或硬编码色值。
- [x] 在 `DockArea` 与移动壳层交付交互式 **Terminal** **Tab** / **Side pane**：支持选择 **Terminal profile**、终端内查找栏、本地相对路径（`path:line(:col)`）与 URL 链接点击跳转、文件拖放路径安全转义、严格 last-interacting-client-wins 尺寸仲裁（聚焦或交互发 `claim`，被动缩放发 `update`）、`!terminal` 快捷键作用域不劫持 `Ctrl+C`/方向键/`Tab`，以及移动端 iOS `InputAccessoryView` 与 Android / 移动 Web 贴底辅助键栏（`Esc`/`Tab`/`Ctrl`/方向键/粘贴，代发后调用 `clearInput()`）。
- [x] 通过 `nsh/test` `open(...)` 直连隔离 `lyrel-daemon` + 真实 `lyrel-terminal-worker` 在显式 Desktop（`windows`）与 Mobile（`ios` / `android`）视口验证终端输入回显、分片回放、查找/链接、双查看者 `claim`/`update` 仲裁、`!terminal` 作用域拦截与移动辅助键栏；`lyrel-native` fmt/clippy、`nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web` 全部通过。

## Comments

- 已于 `feat/slice-2-providers-worktree-terminal` 合入 `ticket/11-client-terminal-pane` (`3b62ad6`) → merge `cb153c1`（零冲突）。
- 集成树独立验证 6 项客户端/原生门禁全部 exit `0`：`ext/lyrel-native` fmt/clippy、`nsh check`、`nsh build`、`nsh test`（**174/174** TSX 测试与 **43/43** `lyrel-native` Rust 单测全绿，含 Desktop Windows / Mobile iOS / Android `terminal_pane_e2e`）、`nsh package --target web`（`13.7 MB`）。
- 备注：NSH `0.11.0` `TerminalProps` 暂未暴露 `iosInputAccessoryViewID`，iOS `InputAccessoryView` 绑定软键盘待上游支持；实机截图与 P95 `< 16ms` 延迟将在 Ticket 12 核销。
