# Lyrel 核心开发闭环（Paseo Parity）全景差异审计与实施计划

> **状态**：`ready-for-agent`  
> **对照基准**：`paseo/`（只读参考，严禁修改或连接 `~/.paseo` 与端口 `6767`）  
> **运行目标**：Lyrel Windows 桌面端（`~/.lyrel`，端口 `6789`，E2E 沙盒 `%TEMP%\lyrel-devloop-e2e`）

---

## 一、全链路隔离与构建基线（Hard Rules）

1. **严格隔离边界**
   - `paseo/` 源码与 `~/.paseo` 全程只读；严禁启动、探测、重启或连接端口 `6767`。
   - Lyrel 使用 `~/.lyrel`（`LYREL_HOME`）与默认端口 `127.0.0.1:6789`；所有 Git/Worktree/文件 E2E 必须操作 `%TEMP%\lyrel-devloop-e2e`，不得污染当前仓库的 git 历史与工作区。
2. **Rust 二进制编译与 Sidecar 分发链路（Windows）**
   - `Cargo.toml` workspace 成员包含 `lyrel-cli`、`lyrel-daemon`、`lyrel-terminal-worker`、`lyrel-protocol` 等；`ext/lyrel-native/Cargo.toml` 为独立 `[workspace]`。
   - `crates/lyrel-cli` 输出单一多角色 `lyrel.exe`（支持 `--daemon`、`--terminal-worker`/`--serve`/`--launch`、`--speech-worker`、`hooks`）。
   - `ext/lyrel-native/src/desktop_daemon.rs` 会依次探测 `LYREL_DAEMON_EXE`、`sidecar/windows/lyrel.exe` 及 `target/{debug,release}/{lyrel-daemon.exe,lyrel.exe}`；而 `crates/lyrel-daemon/src/terminal_service.rs` 的 `resolve_worker_executable` 在同级目录查找 `lyrel-terminal-worker.exe` 或 `lyrel-daemon.exe`。当前仓库尚未生成 `sidecar/windows/`，因此每次重新编译 Rust 后、执行 `nsh build` 或 `nsh run --target windows` **之前**，必须将最新的 `lyrel.exe`、`lyrel-daemon.exe`、`lyrel-terminal-worker.exe` 重新拷贝至 `sidecar/windows/`（禁止使用过期 sidecar）。
   - **Windows 路径斜杠不变量**：前端与 Rust（`fs_service.rs`、`directory_watch.rs`、`directory_suggestions.rs`、`diff_service.rs`、`checkout_ops.rs`）跨边界一律传递 POSIX `/` 相对路径，Windows 侧入口统一把 `\` 转为 `/` 并剥离 `\\?\` 前缀。
3. **统一校验命令**
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo clippy --manifest-path ext\lyrel-native\Cargo.toml --all-targets -- -D warnings`
   - `cargo test --workspace` 与 `cargo test --manifest-path ext\lyrel-native\Cargo.toml`
   - `nsh check`、`nsh build`、`nsh test`（Windows 桌面测试显式指定 `platform: "windows"`）

---

## 二、全景 Gap 清单（Paseo vs Lyrel）

### Slice A：Git 与 Worktree 生命周期
1. **Worktree 创建校验与设置**：`NewWorkspaceScreen.tsx` 缺少类似 `BranchSwitcher.tsx` 的实时 `validateBranch` 校验与分支冲突提示；`WorkspaceSetupDialog.tsx` 硬编码 `HEAD` + `branchOff`。
2. **变更列表实时自动刷新缺失**：`GitRootWatcherManager` 仅在 daemon 内部标记 `WorkspaceGitRuntimeStore` stale，**未向 WebSocket 推送 `checkout_status_update`**；同时 `WorkspaceScreen.tsx` 的 `onDiffEvent` 只更新 `gitDiff`，不触发 `ChangesSidePane` 与顶部 `GitActionsSplitButton` 的状态刷新。
3. **Stage / Unstage / Discard / Commit 路径与同步**：Windows 下 `\` 与 `/` 路径规范化及每次 Git 操作后 `ChangesSidePane`、`ExplorerSidebar(changes)`、Header 分支按钮的联动刷新需加固。
4. **Archive Worktree 清理**：`worktrees.rs` 已实现 `refs/lyrel/kept-commits/<sha>` 与脏检查，但在 Windows 上若子终端或文件观察者尚未释放句柄，`git worktree remove` 可能残留目录，需完善释放顺序、只读属性清理与 `directoryLeftBehind` 提示。

### Slice B：Diff Review 与代码上下文回传
1. **点击变更文件丢弃目标路径**：`WorkspaceScreen.tsx` 向 `ChangesSidePane` 传入 `onOpenFileDiff={() => openUtilityTab("diff", ...)}`，丢弃 `{ path, section, pinned }` 参数，导致 `DiffReviewPanel` 无法定位并滚动到指定文件。
2. **Scope 状态割裂**：`ChangesSidePane.tsx` 将 `checkoutDiffGet` 写入默认 key，而 `DiffReviewPanel.tsx` 读取 `activeCompareKey()`，两者范围未同步。
3. **语法高亮与折叠一致性**：`diff_service.rs` 输出 UTF-16 `DiffHighlightStyle` 经 `diff_assembler.rs` 传给 `DiffView` `decorations`，需校验 Windows 路径后缀解析及折叠/展开状态在 Inline 与 Side-by-Side 切换时的稳定性。
4. **选中变更/代码片段快速发回 Agent**：当前仅有行内评论草稿（`ReviewDraftComment`），缺乏行选区浮动操作栏（"Add to chat" / 一键追加文件或选中片段到 Composer），且在无 `agentId` 的 `draft` 标签页下被禁用。

### Slice C：文件树与代码编辑器
1. **目录树实时监听完全缺失**：`fs_service.rs` 仅有单文件监听（`fs.file.subscribe`），缺少目录级 watch 协议。为保持 `crates/lyrel-protocol/src/session/fs.rs` 与 Paseo `v0.22.4`（`288`/`322`）完全一致，在 Baseline 新增独立扩展模块 `crates/lyrel-protocol/src/session/directory_watch.rs`（采用 `lyrel.fs.directory.*` 前缀标签，复用 `state.file_observer`），让终端或 Agent 新建/重命名/删除文件后 `ExplorerSidebar` 自动防抖刷新。
2. **Quick-Open (`Ctrl+P`) 覆盖不全**：`command_center_search.ts` 同步扫描上限 24 个目录 / 1500 项，深层文件丢失；需接入后端递归模糊搜索 `HostApi.directorySuggestions`。
3. **多标签 Preview / Pin 与 `line:col` 跳转失效（已锁定单 DockArea Tab 方案）**：当前 `WorkspaceScreen.tsx` 为每个文件新建带 `hideTabBar` 的 DockArea 标签页，绕过了 `EditorPanel` 自身的预览/固定标签模型，且丢弃 `line`/`column` 与脏点 `●`。实施锁定 **Option A**：保留唯一共享的 `"editor"` DockArea 标签页承载 `<EditorPanel />`（`hideTabBar={false}`），通过 `code_workflow_store.ts` 的 `EditorJumpTarget` 驱动斜体预览标签、固定标签、脏点 `●` 与 `line:col` 定位；同时保持 `src/ui/code/index.ts` 导出签名稳定。
4. **保存/查找快捷键作用域**：`EditorPanel.tsx` 仅在 `Editor` 自身 `onFocus` 时绑定 `mod+s` / `mod+f`，焦点在工具栏或 Markdown 预览区时失效。
5. **Composer `@files` 串联断链**：`timeline_utils.ts` 的 `extractInlineText` 未处理 `node.type === "mention"`，从 `RichEditor.docJson()` 提取纯文本时会直接丢弃 `@path` 节点；且 `ExplorerSidebar` 的 `onAddToChat` 尚未接入 `WorkspaceScreen`。

### Slice D：内置 PTY 终端
1. **Windows Shell 与 ConPTY 适配**：`terminal_profiles.rs` 缺少对 Windows 下 `pwsh.exe`、`powershell.exe`、`cmd.exe`、Git Bash 的自动探测；`terminal_service.rs` 的 `resolve_worker_executable` 在仅存在多角色 `lyrel.exe` 时需支持自举回退。
2. **工具栏、右键菜单与 OS 文件拖拽**：`WorkspaceScreen.tsx` 传递 `showToolbar={false}` 隐藏了新建终端、Shell Profile、Split、Find 与 Kill 按钮；`TerminalPane.tsx` 缺少右键菜单（Copy / Paste / Paste Escaped Path / Split / Find / Clear）及 `onFileDrop`（OS Explorer 拖拽路径自动按 PowerShell/cmd/POSIX 引号转义粘贴）。
3. **快捷键合规**：`TerminalPane.tsx` 硬编码 `keymap.bind("ctrl+j", ...)`，绕过了 `commandBus` 与用户自定义快捷键；需统一走 `commandBus` 并验证 Windows 下 `Ctrl+Shift+C/V`、选区复制及 `Ctrl+F` 不误抢占 shell 按键。
4. **Daemon / Workspace 重连恢复**：`WorkspaceScreen.tsx` 初始化时只拉取 `listAgents`，**从未调用 `api.listTerminals`**，导致 `keepTerminals: true` 时重开工作区或重启客户端后无法恢复存活 PTY 标签页及 scrollback。

### Slice E：全局效率与 UX 细节
1. **Windows 平台修饰键与快捷键标签**：保留现有 `COMMAND_IDS`（如 `diffNewTab` 保持 `mod+shift+g`、`composerDictation` 保持 `mod+d`、`terminalNewTab` 保持 Windows/Linux `mod+j` / macOS `ctrl+shift+\``），仅补充缺失命令（如 `editorSave` = `mod+s`）；`WorkspaceScreen.tsx` 中硬编码的 `"⌘J"`、`"⇧⌘A"`、`"⌘D"` 改为复用 `src/actions/registry.ts` 既有的 `formatShortcutLabel`。
2. **命令面板（`Ctrl+K`）与焦点闭环**：完善 `CommandCenter` 全量动作覆盖、`Escape` 遮罩优先级及关闭后原焦点元素恢复。
3. **Composer 图片/文件粘贴与拖拽上传**：`RichComposer.tsx` 仅绑定 `onDrop`（应用内拖拽），**缺少 NSH 0.12 OS 文件拖拽必需的 `onFileDrop`**；`handlePasteFiles` 只读取 `paste.files` 而**忽略 `paste.uris`**（Windows Explorer 复制文件后 `Ctrl+V` 无效）。
4. **草稿持久化竞态**：`RichComposer.tsx` 异步调用 `draftStore.hydrateFromStorage()` 后未等待加载完成即渲染，启动后持久化草稿无法回填到编辑器。
5. **系统通知与侧边栏 Unread / `needs_input` 状态断连**：daemon `notifications.rs` 已发送 `agent_attention_required` / `terminal_attention_required`，但前端未连接 `NotificationService`；`Sidebar.tsx` 左侧状态槽仅展示服务脚本健康度而非 Paseo 优先级状态（`needs_input` > `failed` > `running` > `waiting` > `unread`）；`workspace.mark_unread.request` 在 protocol 已定义但 daemon 尚无处理器。

---

## 三、分阶段执行架构与无重叠文件边界

为保证 5 个核心切片可完全并行推进、零合并冲突，拆分为 **Stage 1（Baseline）→ Stage 2（A–E 并行）→ Stage 3（Integration 串联）**：

### Stage 1：`baseline`（先落地并过编译与测试）
- **职责**：打通跨切片共享协议、`WorkspaceRecord.unread`、`SharedDaemonState` 广播辅助方法、`lyrel-native` 桥接（`#[derive(JsObject)]` DTO、区分 `HostApi` 实例方法与 `HostRuntime` 跨主机事件）、共享 store 契约、`locales/*.yml` 全量预设 key 与既有 `formatShortcutLabel` 复用。
- **独占文件**：
  - Protocol & Daemon 路由：`crates/lyrel-protocol/src/session/mod.rs`、`crates/lyrel-protocol/src/session/directory_watch.rs`（新增，不动 `fs.rs`）、`crates/lyrel-daemon/src/lib.rs`、`crates/lyrel-daemon/src/authorization.rs`、`crates/lyrel-daemon/src/http_server.rs`（含 `broadcast_checkout_status_update` 供 `git_root_watcher` 与 `slice-a` `checkout_ops.rs` 复用）、`crates/lyrel-daemon/src/ws_transport.rs`、`crates/lyrel-daemon/src/workspaces.rs`（`WorkspaceRecord.unread` + `workspace.mark_unread.request` / `workspace.clear_attention.request`）、`crates/lyrel-daemon/src/git_root_watcher.rs`、`crates/lyrel-daemon/src/workspace_git_runtime.rs`、`crates/lyrel-daemon/src/directory_watch.rs`（新增，复用 `state.file_observer`）
  - Native Bridge：`ext/lyrel-native/src/lib.rs`、`ext/lyrel-native/src/host_runtime.rs`、`ext/lyrel-native/src/slice3_dto.rs`（`HostApi`: `markWorkspaceUnread` / `clearWorkspaceAttention` / `subscribeDirectory` / `unsubscribeDirectory` / `readLocalFileBytes`；`HostRuntime`: `onCheckoutStatusUpdate` / `onDirectoryUpdate` / `onAgentAttentionRequired` / `onTerminalAttentionRequired`）
  - i18n 与 Frontend 共享层：`locales/en.yml`、`locales/zh-CN.yml`（预埋 A–E 及集成所需全部词条，并行切片不修改 `locales/*.yml`）、`src/components/directory_state.ts`（扩展 `DirectoryWorkspaceView.unread` / `attentionReason`）、`src/actions/commands.ts`、`src/actions/registry.ts`、`src/actions/registry.test.ts`、`src/components/shell_shortcuts.ts`、`src/store/code_workflow_store.ts`、`src/store/code_workflow_store.test.ts`

### Stage 2：5 个完全正交的并行切片（严禁跨边界修改文件）
- **`slice-a`（Git & Worktree）**：
  - `crates/lyrel-daemon/src/worktrees.rs`、`worktree_include.rs`、`checkout_ops.rs`
  - `src/components/NewWorkspaceScreen.tsx`、`WorkspaceSetupDialog.tsx`、`WorktreeSetupCallout.tsx`、`WorkspaceArchiveFlow.tsx`、`src/editor/BranchSwitcher.tsx`、`src/editor/git_utils.ts`、`src/git/GitActionsSplitButton.tsx`、`src/git/policy.ts`、`src/git/policy.test.ts`、`src/diff/ChangesSidePane.tsx`、`src/components/slice2_worktree_provider_e2e.test.tsx`、`src/editor/editor_branch_e2e.test.tsx`
- **`slice-b`（Diff Review & Code Context）**：
  - `crates/lyrel-daemon/src/diff_service.rs`、`ext/lyrel-native/src/diff_assembler.rs`
  - `src/diff/DiffReviewPanel.tsx`、`DiffFallbackCard.tsx`、`DiffOverviewRuler.tsx`、`diff_projection.ts`、`diff_projection.test.ts`、`review_handoff.ts`、`DiffReviewFixture.tsx`、`diff_review_e2e.test.tsx`、`src/ui/code/DiffView.tsx`
- **`slice-c`（File Tree & Code Editor）**：
  - `crates/lyrel-daemon/src/fs_service.rs`、`file_observer.rs`、`directory_suggestions.rs`
  - `src/explorer/ExplorerSidebar.tsx`、`explorer_service.ts`、`explorer_types.ts`、`explorer_types.test.ts`、`explorer_projection.test.ts`、`ExplorerEntryDialogs.tsx`、`ExplorerFixture.tsx`、`explorer_e2e.test.tsx`、`src/editor/EditorPanel.tsx`、`file_routing.ts`、`editor_utils.test.ts`、`src/ui/code/Editor.tsx`、`src/components/command_center_search.ts`、`command_center_search.test.ts`、`timeline_utils.ts`、`timeline_utils.test.ts`、`src/composer/suggestions.ts`、`suggestions.test.ts`
- **`slice-d`（Built-in PTY Terminal）**：
  - `crates/lyrel-terminal-worker/src/pty_manager.rs`、`launcher.rs`、`crates/lyrel-daemon/src/terminal_service.rs`、`terminal_profiles.rs`、`terminal_activity.rs`、`ws_terminal_rpc.rs`、`ext/lyrel-native/src/terminal_bridge.rs`
  - `src/components/TerminalPane.tsx`、`terminal_utils.ts`、`terminal_utils.test.ts`、`TerminalPaneFixture.tsx`、`terminal_pane_e2e.test.tsx`、`src/ui/terminal/Terminal.tsx`
- **`slice-e`（Global Efficiency & UX）**：
  - `crates/lyrel-daemon/src/notifications.rs`
  - `src/components/CommandCenter.tsx`、`command_center_state.ts`、`KeyboardShortcutsDialog.tsx`、`Sidebar.tsx`、`src/store/sidebar_view_store.ts`、`sidebar_view_store.test.ts`、`shortcuts_store.ts`、`workspace_mru_store.ts`、`src/composer/RichComposer.tsx`、`AgentControls.tsx`、`attachments.ts`、`attachments.test.ts`、`AttachmentTray.tsx`、`draft_store.ts`、`draft_store.test.ts`、`rich_composer_e2e.test.tsx`、`src/notifications/service.ts`、`presence.ts`、`preferences.ts`、`notifications.test.ts`、`notifications_ui.test.tsx`、`src/pages/ShellWindow.tsx`、`src/components/AppShell.tsx`（含 `getAppNotificationService().start()` / `hydrate()` 与 `HostRuntime` 提醒事件订阅接线）

> **Stage 2 交付物要求**：每个切片完成后必须输出对应 `.scratch/paseo-devloop-parity/slice-{a,b,c,d,e}.md`（简体中文），记录修改清单、测试证据与遗留边界。

### Stage 3：`integration`（串行总装与 E2E 验证）
- **独占文件**：`src/components/WorkspaceScreen.tsx`、`src/components/shell.test.tsx`、`src/components/paseo_devloop_parity_e2e.test.tsx`（新增）
- **总装任务与最终交付**：将 Slice A–E 接入 `WorkspaceScreen.tsx`（传透 `DiffFocusTarget`、统一 `"editor"` 单标签 + `openEditorTab(path, { line?, column?, preview? })` + 脏点提示、`TerminalPane` 工具栏/重连恢复、`ExplorerSidebar` "Add to chat"、复用 `formatShortcutLabel` 替换 macOS 硬编码文案、draft 下 Diff 片段发送至 Composer），随后在 `%TEMP%\lyrel-devloop-e2e` 上执行完整 Windows 桌面 E2E 与明暗主题截图对比，并输出 `.scratch/paseo-devloop-parity/report.md`（简体中文）。
