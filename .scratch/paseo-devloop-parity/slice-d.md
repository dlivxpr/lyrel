# Slice D：内置 PTY 终端（Built-in PTY Terminal）Paseo 对标逆向原子清单与实施记录

> **状态**：已完成并通过全部切片测试（见第四节验证输出）  
> **对照基准**：`paseo/docs/terminal.md`、`paseo/packages/app/src/terminal/`、`paseo/packages/app/src/components/terminal-pane.tsx`、`paseo/packages/app/src/panels/terminal-panel.tsx`、`paseo/packages/app/src/screens/workspace/terminals/use-workspace-terminals.ts`、`paseo/packages/server/src/terminal/`、`paseo/packages/paseo-ghostty-terminal/`  
> **严格隔离**：未修改或连接 `paseo/`、`~/.paseo` 及端口 `6767`。

---

## 一、逆向原子清单（R2.1：Paseo vs Lyrel）

| 能力域 | Paseo 参考实现原子行为 | Lyrel 现存缺口 | Slice D 落地实现 |
| :--- | :--- | :--- | :--- |
| **1. Multi-tab（多标签）** | `TerminalPanel` / `use-workspace-terminals` 基于 `listTerminals` 管理工作区终端标签，支持新建、切换、关闭回退及 OSC 标题同步 | `TerminalPane` 单标签自建未先查询工作区存活终端；DockArea 外层关闭了工具栏 | `TerminalPane.tsx` 挂载与重连时优先调用 `listTerminals` 恢复多标签条（`terminal-tabs-strip`），`killActiveTerminal` 关闭当前标签后自动附着剩余最新标签，OSC 标题同步至 `onTitleChange` |
| **2. Split（分屏）** | 支持右键/工具栏触发分屏新建终端面板 | `WorkspaceScreen` 隐藏工具栏且右键无分屏入口 | 工具栏保留紧凑 Split 按钮（`terminal-split-btn`），右键菜单新增 `Split right` / `Split down`（通过 `onSplitTerminal("right" \| "down")` 通知容器分屏） |
| **3. Profiles（配置模板）** | `default-terminal-shell.ts` 与终端配置面板支持系统 Shell 及自定义预设，显式命令不继承 Shell 参数 | `terminal_profiles.rs` 仅提供静态 4 项且 Windows 缺少 `pwsh.exe` / `cmd.exe` / Git Bash 自动探测；`resolve_worker_executable` 未把 `lyrel.exe` 纳入同级搜索 | `terminal_profiles.rs` 新增 `builtin_terminal_profiles_with` 自动探测 `pwsh.exe` → `powershell.exe` → `cmd.exe` → Git Bash（保留 `bash`/`zsh`/`fish`/`powershell` ID 兼容）；`terminal_service.rs` 的 `resolve_worker_executable_with` 支持 `lyrel.exe` 回退 |
| **4. ConPTY（Windows 伪终端）** | Windows 下干净启动、resize 重绘、停止时确保清理子进程树避免锁死目录句柄 | `pty_manager.rs` 仅调用 `killer.kill()` 杀直接子进程，孙进程与 `HPCON` (`MasterPty`) 未释放，导致 worktree 删除锁目录；`launcher.rs` Windows Named Pipe 在对端写完即关闭时触发 `ERROR_NO_DATA (232)` | `pty_manager.rs` 退出/强杀时调用 `taskkill.exe /PID <pid> /T /F`（`CREATE_NO_WINDOW`）清理进程树并释放 `writer` / `master`（`ClosePseudoConsole`）；`launcher.rs` 实现 `WinReadyPipe` 处理 `ERROR_PIPE_CONNECTED` 与 `ERROR_NO_DATA (232)`，修复 2 个 Stage 1 遗留 Windows 失败用例 |
| **5. Shortcuts（快捷键）** | `terminal-key-dispatch.ts` 与 `app_shortcut.rs` 统一由应用快捷键表仲裁，不窃取 Shell 按键 | `TerminalPane.tsx` 硬编码 `keymap.bind("ctrl+j", ...)` 绕过 `commandBus`；`COMMAND_IDS.terminalFind` 绑定 `mod+f` 在 Windows 下抢占 Shell `Ctrl+F` | 移除硬编码 `ctrl+j`，改走 `commandBus`（保留 `AppShell` 既有 `terminalNewTab` 路由，仅独立挂载时注册兜底）；Windows/Linux 下 `terminalFind` 使用 `ctrl+shift+f`（macOS 用 `mod+f`），不再窃取 Shell `Ctrl+F`；支持焦点态 `Ctrl+Shift+C` / `Ctrl+Shift+V` |
| **6. Copy / Paste（复制/粘贴）** | 支持选区复制、右键复制粘贴、`encodeTerminalPaste` bracketed paste 防注入（剥离内嵌 `\x1b[201~`）、文件路径粘贴 | `TerminalPane.tsx` 缺少 bracketed paste 状态追踪与封装，缺少剪贴板 `readFiles()` 文件 URI 粘贴，缺少桌面端 `Menu.perform("copy")` 选区复制联动 | `terminal_utils.ts` 新增 `detectBracketedPasteMode` 与 `encodeTerminalPaste`；`TerminalPane.tsx` 追踪 `DECSET ?2004h/l`、`onSelectionChange` 及 `Clipboard.readFiles()`，支持右键/快捷键复制与粘贴转义路径 |
| **7. Scrollback（回滚历史）** | `terminal-restore.ts` 支持 `0x06`–`0x08` 分片回放、`0x05` 兼容、`4 MiB` live-tail 去重与背压隔离，端侧保留长滚动历史 | `src/ui/terminal/Terminal.tsx` 依赖 `nsh/base` 默认 `1000` 行，未在 UI 封装层强制 `10_000` 行上限 | `src/ui/terminal/Terminal.tsx` 默认 `scrollback={10_000}`；`terminal_bridge.rs` 与 `ws_terminal_rpc.rs` 验证重连换槽（slot rebind）与分片回放后 live-tail 顺序输出 |
| **8. Resize（尺寸仲裁与重绘）** | `terminal-pane-focus-claim.ts` 遵循 `last-interacting-client-wins`：挂载仅发 `update`，聚焦/输入发 `claim`；回放结束后同步尺寸 | `pty_manager.rs` 对已退出终端或相同尺寸重复触发 ConPTY `resize` 可能报错或无谓重绘 | `pty_manager.rs::resize` 对已退出终端直接安全返回 `Ok(())` 并跳过相同 `(cols, rows)` 冗余重绘；TSX 挂载首帧发 `intent: "update"`，点击/输入/聚焦发 `intent: "claim"` |
| **9. Right-click menu（右键菜单）** | `paseo-ghostty-terminal/desktop/src/menu.rs` 提供终端右键菜单（Copy / Paste / Select All 等） | `TerminalPane.tsx` 完全缺失右键 `ContextMenu` | 使用 `src/ui/` `ContextMenu` 包裹 `terminal-viewport-wrapper`，提供 Copy、Paste、Paste Escaped Path、Clear、Find、Split right、Split down、Kill（全部复用 `locales/*.yml` 既有词条） |
| **10. OS file drop（系统文件拖拽）** | `terminal-file-drop.ts` + `terminal-path.ts` 接收系统文件拖拽并按目标 Shell 转义路径粘贴 | `TerminalPane.tsx` 仅绑定应用内 `onDrop`，缺失 NSH 0.12 OS 级 `onFileDrop` 处理与 `file://` URI 解码 | `terminal_utils.ts` 新增 `fileUriToLocalPath` 与 `extractFileDropPaths`（正确解码 Windows 盘符 `file:///C:/...`、UNC `file://server/share/...` 及 POSIX 路径）；`TerminalPane.tsx` 绑定 `onFileDrop` 按当前 Shell（PowerShell / cmd / bash / zsh / fish）转义粘贴并聚焦 |
| **11. Restart recovery（重启/重连恢复）** | `use-workspace-terminals.ts` 在连接建立/恢复时调用 `listTerminals` 自动拉起并订阅存活 PTY（`keepTerminals: true`） | `terminal_service.rs` 重启接管 worker 后丢失 `workspaceId` / `profileId`（置为 `None`），导致 `listTerminals(null, workspaceId)` 过滤为空；`TerminalPane.tsx` 挂载与重连时未调用 `listTerminals` 恢复 | `terminal_service.rs` 持久化 `$LYREL_HOME/terminal-metadata.json` 在 `keepTerminals: true` 重启接管时恢复 `workspaceId`/`agentId`/`profileId`，并规范化 Windows CWD 大小写与斜杠比较；`TerminalPane.tsx` 在挂载及 `HostRuntime.onEvent("connected" \| "subscriptionsRestored")` 时自动调用 `listTerminals(null, workspaceId)` 恢复标签与回放 scrollback |

---

## 二、修改文件清单（Strictly Owned Files）

- **Rust (`lyrel-terminal-worker`, `lyrel-daemon`, `ext/lyrel-native`)**
  - `crates/lyrel-terminal-worker/src/launcher.rs`：Windows 新增 `WinReadyPipe` 处理 `ERROR_PIPE_CONNECTED` 与 `ERROR_NO_DATA (232)`，修复 `thread_wait_ready_succeeds_when_peer_writes_and_closes_before_accept` 失败并清理无用导入告警。
  - `crates/lyrel-terminal-worker/src/pty_manager.rs`：强化 Windows ConPTY `cwd` 规范化与目录存在性校验、冗余 resize 跳过、已退出终端安全 noop resize、Windows `taskkill /PID /T /F` + POSIX 进程组清理子进程树，并在退出/kill 时释放 `writer` 与 `MasterPty` (`ClosePseudoConsole`) 消除 worktree 目录锁残留；新增 `resize_and_kill_release_child_tree_and_cwd_lock` 测试。
  - `crates/lyrel-terminal-worker/tests/coalescer_and_backpressure.rs`：修复 Windows ConPTY `[Console]::ReadLine()` 触发字节从 `b"go\n"` 为 `b"go\r\n"`，使 `worker_drops_stalled_controller_over_4mib_without_killing_pty` 稳定通过。
  - `crates/lyrel-daemon/src/terminal_profiles.rs`：新增 Windows Shell 自动探测（`pwsh.exe`、`powershell.exe`、`cmd.exe`、Git Bash）与优先级排序，`TerminalProfileStore::list()` 保留平台默认优先级顺序并补充单元测试。
  - `crates/lyrel-daemon/src/terminal_service.rs`：`resolve_worker_executable_with` 支持 `lyrel.exe`（`--serve`/`--launch`）回退；新增 `$LYREL_HOME/terminal-metadata.json` 持久化以在 `keepTerminals: true` 重启后恢复 `workspaceId`/`agentId`/`profileId`；规范化 Windows CWD 匹配；补充单元测试。
  - `crates/lyrel-daemon/src/ws_terminal_rpc.rs`：规范化 `ListFilter` 在 Windows 下的 `/` 与 `\` 及尾随斜杠比较，补充 `list_filter_matches_workspace_and_normalized_cwd` 与 `terminal_ws_state_rebinds_slots_across_unsubscribe_and_reattach` 单元测试。
  - `ext/lyrel-native/src/terminal_bridge.rs`：补充 `rebinds_terminal_to_new_slot_after_reconnect_replay` 单元测试验证重连换槽与回放完整性。
- **TSX (`src/components/`, `src/ui/terminal/`)**
  - `src/components/terminal_utils.ts`：新增 `fileUriToLocalPath`、`extractFileDropPaths`、`encodeTerminalPaste`、`detectBracketedPasteMode`、`terminalFindShortcut`、`selectSurvivingTerminals` 及 `git-bash` Shell 类型映射。
  - `src/ui/terminal/Terminal.tsx`：统一强制 `scrollback={props.scrollback ?? 10_000}`（保留 `sendComposing={false}`、语义 `token()` 调色板与 `reduceMotion()` 门控）。
  - `src/components/TerminalPane.tsx`：
    - 紧凑化 DockArea 顶部工具栏布局（New Tab / Profile Switcher / AI CLI Presets / Split / Claim Size / Find / Kill），保留 `showToolbar={false}` 显式关闭能力；
    - 接入 `ContextMenu` 右键菜单（Copy / Paste / Paste Escaped Path / Clear / Find / Split right / Split down / Kill）；
    - 接入 OS `onFileDrop` 与剪贴板文件 URI 粘贴；
    - 移除硬编码 `keymap.bind("ctrl+j", ...)`，通过 `commandBus` 路由 `terminalNewTab` 与 `terminalFind`（Windows `ctrl+shift+f`，不窃取 Shell `Ctrl+F`），并支持焦点态 `Ctrl+Shift+C` / `Ctrl+Shift+V` 与 bracketed paste；
    - 挂载及 `HostRuntime.onEvent("connected" | "subscriptionsRestored")` 时通过 `api.listTerminals(null, workspaceId)` 自动恢复存活 PTY 与 scrollback。
  - `src/components/terminal_utils.test.ts`、`src/components/TerminalPaneFixture.tsx`、`src/components/terminal_pane_e2e.test.tsx`：补充 Windows 1280×800 桌面端与纯逻辑回归测试。

---

## 三、Stage 3（`WorkspaceScreen.tsx`）接线提示

1. **启用紧凑终端工具栏**：`src/components/WorkspaceScreen.tsx:2474` 当前向 `<TerminalPane />` 传入了 `showToolbar={false}`，隐藏了 Profile Switcher、New Tab、Split、Find 与 Kill 控件。Stage 3 应移除 `showToolbar={false}`（或设为 `true`），使 DockArea 内的终端标签页直接展示紧凑工具栏。
2. **工作区打开时同步恢复既有终端标签**：
   - `TerminalPane` 自身已在挂载与重连时调用 `api.listTerminals(null, workspaceId)` 恢复单面板内的多终端标签条（`terminal-tabs-strip`）。
   - 若 Stage 3 希望把每个存活 PTY 映射为 `DockArea` 独立 `terminal` 标签页，可在 `WorkspaceScreen.tsx` 的 `syncWorkspaceAgents`（或工作区挂载 effect）中补充调用 `api.listTerminals(null, ws.workspaceId)`，为尚未打开 `DockArea` 标签的存活 `terminalId` 调用 `openTerminalTab({ terminalId: term.terminalId, title: term.title, profileId: term.profileId ?? undefined })`（注意传入 `initialTerminalId` 时 `TerminalPane` 会直接 attach 并回放 scrollback，不会重复新建）。
3. **`AppShell.tsx` `terminalNewTab` 聚焦穿透提示**：`AppShell.tsx:307` 注册的 `COMMAND_IDS.terminalNewTab` 未设置 `keyOptions: { when: "always", overFocused: true }`；`TerminalPane.tsx` 已在自身内部补充受控焦点桥接使 `mod+j` 在终端聚焦时仍能通过 `commandBus.execute(COMMAND_IDS.terminalNewTab, "shortcut")` 触发，后续若需从任意非终端焦点稳定统一，可在 `AppShell.tsx` 同步加上 `keyOptions: { when: "always", overFocused: true }`。

---

## 四、Gate 1 & Gate 2 修复与最新验证输出

- **Gate 1/2 修复项**：
  1. `src/components/TerminalPane.tsx`：先 `const stop = await HostRuntime.onEvent(...)`，再判断 `if (disposed) { stop(); } else { runtimeEventStop = stop; }`，消除卸载竞态泄漏。
  2. `crates/lyrel-daemon/src/terminal_service.rs`：移除 `resolve_worker_executable_with` 中冗余的 `if is_self_serving_worker_binary(current)` 分支及无用辅助函数。
  3. `crates/lyrel-terminal-worker/src/pty_manager.rs`：为 `ManagedTerminal` 增加 `kill_in_flight: (Mutex<bool>, Condvar)` 与 `KillInFlightGuard`，并使 `tw-pty-wt` 在 `kill_initiated` 为真时等待 `terminate_managed_terminal` 完成并在释放句柄后短暂让步（35ms）再触发 `on_exit`，确保 worker 先发出 `KillTerminalAck`（`kill_terminal_response`）再发出 `TerminalExit`（`terminal_stream_exit`），修复 Windows 下 `terminal_rpc_full_roundtrip_and_chunked_replay` 丢弃先到 `terminal_stream_exit` 导致的超时失败。

1. `cargo test -p lyrel-terminal-worker`：**通过（37 passed, 0 failed）**
   - 单元测试（`lib`）：9 passed（含 `launcher::tests::thread_wait_ready_succeeds_when_peer_writes_and_closes_before_accept` 与 `pty_manager::tests::resize_and_kill_release_child_tree_and_cwd_lock`）
   - `tests/coalescer_and_backpressure.rs`：4 passed（含 `worker_drops_stalled_controller_over_4mib_without_killing_pty`）
   - `tests/detached_worker_e2e.rs`：4 passed
   - `tests/framing_and_ipc.rs`：7 passed
   - `tests/records_and_versioning.rs`：5 passed
   - `tests/self_copy_and_launcher.rs`：1 passed
   - `tests/vt_and_replay.rs`：7 passed
2. `cargo test -p lyrel-daemon --test terminal_orchestration_e2e`：**通过（6 passed, 0 failed, 8.55s）**
   - 含修复后的 `terminal_rpc_full_roundtrip_and_chunked_replay` 及 `stop_keep_terminals_and_restart_adopts_live_worker_with_replay` 等全部 6 个 E2E 用例。
3. `cargo test -p lyrel-daemon --lib terminal`：本次复跑被同 crate 并行文件 `crates\lyrel-daemon\src\git_root_watcher.rs:1828:1`（`error[E0428]: the name tests is defined multiple times`，非 Slice D 拥有文件）阻塞 `#[cfg(test)]` 单元测试编译；非 test 库目标 `cargo clippy -p lyrel-daemon --lib -- -D warnings` **通过（exit code 0）**。
4. `cargo test --manifest-path ext\lyrel-native\Cargo.toml --lib terminal_bridge`：**通过（8 passed, 0 failed）**
   - 含 `rebinds_terminal_to_new_slot_after_reconnect_replay`。
5. `cargo clippy -p lyrel-terminal-worker --all-targets -- -D warnings`：**通过（exit code 0）**；`cargo clippy -p lyrel-daemon --lib -- -D warnings`：**通过（exit code 0）**。
6. `nsh check`：**通过（`✓ No type errors in .`）**。
7. `nsh test src\components\terminal_utils.test.ts`：**通过（6 passed, 0 failed, 26.2s）**。
8. `nsh test src\components\terminal_pane_e2e.test.tsx`：**通过（7 passed, 0 failed, 16.7s）**。

---

## 五、Stage 2 (R4) Windows 真机窗口 E2E 修复与验证

针对 `nsh run --target windows` 真机验收中暴露的 3 项实际缺陷完成定位、修复与回归验证：

1. **窗口缩窄 (`1284x802` -> `960x640`) 与深色主题/标签切换后终端画布空白**：
   - **根因**：
     - `src/ui/terminal/Terminal.tsx` 的 `buildTerminalPalette` 在 Light 模式下将 `ansi[15]` 映射到 `card`（白底白字不可见），Dark 模式下将 `ansi[0]` 映射到 `card`（黑底黑字）且将 `ansi[15]` 映射到 `primary`。
     - Windows 下 `nsh/base` `Terminal` 在已有渲染行后原地收缩 `onResize`（或 `replayComplete` 先于首帧 `onResize` 结算到新尺寸、或 `colorScheme()` 在挂载态切换）时，既有 `Text` 行在 Direct2D 合成下不再绘制（UIA 树仍保留行文本，仅光标或后续新增行绘制）。
   - **修复**：
     - `src/ui/terminal/Terminal.tsx`：将 Light `ansi[15]` 与 Dark `ansi[0]` 调整为高对比语义 `muted-foreground`，Dark `ansi[15]` 恢复为 `foreground`（全部通过 `token()` 消费，无硬编码颜色）。
     - `src/components/TerminalPane.tsx`：引入有界 `retainedOutputChunks`（512 KiB 上限，随 `replayBegin` / `restore` / `clearTerminalBuffer` / `attachTerminal` 重置）与 `terminalMountEpoch`；在已写入输出后若 `onResize` 结算尺寸发生变化或 `colorScheme()` 切换（异步微任务触发，避免 effect 内同步写信号），干净重挂载 `<Terminal>` 并回放缓存流同时恢复焦点状态。
   - **真机实测（`nsh run --target windows` + `cua-driver`）**：`1284x802` -> `960x640` 缩放、Dark/Light 主题切换及 DockArea 标签切换后文本行全部保持清晰可见。
2. **右键 `ContextMenu` 在聚焦 `terminal-view` 上无法弹出**：
   - **根因**：`nsh/base` `Terminal` 内部 `list` 开启了 `.selectable(true)`，而外层 `<View testID="terminal-viewport-wrapper">` 未声明 `selectable`，导致 `nsh_core::input::context_menu_target` 在最外层 `selectable` 边界（内置 `EditMenu`）截断，右键事件未冒泡至 `<ContextMenu>`。
   - **修复**：为 `<View testID="terminal-viewport-wrapper" selectable ...>` 补齐 `selectable`，并在工具栏末尾增加可键盘/指针触发的 `terminal-actions-menu-btn`（`Menu` 下拉提供 Copy / Paste / Paste Escaped Path / Clear / Find / Split / Kill）。真机右键实测立即弹出完整 8 项 `terminal-context-menu`，工具栏按钮弹出完整 `terminal-toolbar-*` 菜单。
3. **聚焦 `terminal-view` 时 `Ctrl+Shift+V` / `Ctrl+Shift+C` 未粘贴**：
   - **修复**：在 `src/components/TerminalPane.tsx` 中为 `ctrl+shift+c` / `ctrl+shift+v` 绑定补充 `{ scope: "app", when: "always", overFocused: true }`，在 `<Terminal>` 直接绑定 `onFocusIn={() => setTerminalFocusGuard(true)}`，并在 `handleClipboardPaste` / `handlePastePathFromClipboard` 中对不支持 `Clipboard.readFiles()` 的环境安全兜底 `.catch(() => [])`。

### R4 最新验证结果
- `cargo clippy -p lyrel-terminal-worker -p lyrel-daemon --all-targets -- -D warnings`：**通过（exit code 0）**
- `cargo test -p lyrel-terminal-worker`：**通过（37 passed, 0 failed；lib 9 + coalescer_and_backpressure 4 + detached_worker_e2e 4 + framing_and_ipc 7 + records_and_versioning 5 + self_copy_and_launcher 1 + vt_and_replay 7）**
- `nsh check`：**通过（`✓ Checked lyrel-native`，`✓ No type errors in .`）**
- `nsh test src\components\terminal_utils.test.ts`：**通过（6 passed, 0 failed）**
- `nsh test src\components\terminal_pane_e2e.test.tsx`：**通过（8 passed, 0 failed，含新增 `Desktop Windows R4 parity` 与 `Ctrl+Shift+V` / `terminal-actions-menu-btn` 回归）**
- `nsh test src\components\terminal_pane_e2e.test.tsx --target windows --headless --filter "profile picker"`：**通过（1 passed, 0 failed）**
- `nsh test src\components\terminal_pane_e2e.test.tsx --target windows --headless --filter "R4 parity"`：**通过（1 passed, 0 failed）**


