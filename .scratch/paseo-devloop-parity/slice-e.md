# Stage 2: Slice E — 全局效率与 UX 细节（Paseo Parity 审计与实施记录）

> **状态**：`completed`（R2.1 清单实现与回归验证完成）  
> **对照基准**：`paseo/packages/`（只读参考，严禁修改或连接 `~/.paseo` / `6767`）  
> **运行目标**：Windows 桌面端（`platform: "windows"`，`1280×800`）

---

## 一、R2.1 逆向原子清单（Paseo Reference vs Lyrel）

### 1. Command Palette、平台快捷键与焦点闭环
| # | Paseo 参考行为（源码依据） | Lyrel 当前状态 | Slice E 修复目标 |
| :--- | :--- | :--- | :--- |
| E-1 | `Ctrl+K`（Win/Linux）/ `Cmd+K`（macOS）全局打开/切换 Command Palette（`paseo/packages/app/src/command-center/command-center.tsx`） | `AppShell.tsx` 注册 `commandCenter.open` = `"mod+k"`（`!terminal && !browser_guest`），重复按快捷键未切换关闭 | 保持 `mod+k` 主快捷键，支持快捷键再次触发时切换关闭并恢复焦点；确保 `formatShortcutLabel` 在 Windows 渲染 `Ctrl+K` |
| E-2 | 所有菜单/快捷键弹窗按 OS 规范显示修饰键（Windows 显示 `Ctrl+...`，macOS 显示 `⌘`） | `KeyboardShortcutsDialog.tsx` 已用 `formatShortcutLabel`，但未将 `editor.*`（`editor.save`）归入 `groupTabs`，`RichComposer.tsx` 焦点提示直接调用 `keymap.label("mod+l")` | `KeyboardShortcutsDialog.tsx` 将 `"editor"` 纳入 `groupTabs` 分类；`RichComposer.tsx` 改用 `formatShortcutLabel(commandBus.effectiveShortcut(...) ?? "mod+l")`；全量排查 owned 文件零硬编码 `⌘` |
| E-3 | `when` 上下文与 `Escape` 遮罩栈优先级（`paseo/packages/app/src/keyboard/focus-scope.ts`） | `RichComposer.tsx` 仅设置 `composer_focused`，`workspaceSelectionClear` 的 `escape` 缺少 `when` 约束 | `RichComposer.tsx` 同步维护 `composer` 与 `composer_focused` 上下文标记；`AppShell.tsx` 为 `workspaceSelectionClear` 补充 `GLOBAL_NON_OVERLAY_WHEN` 避免与遮罩冲突；保持 `Escape` 按栈顶顺序逐层关闭（输入清空 -> 子面板返回 -> 关闭弹窗） |
| E-4 | 关闭 Command Palette / 快捷键弹窗后将焦点恢复至原触发元素（`paseo/packages/app/src/utils/command-center-focus-restore.ts`） | `OverlayEntry.restoreFocus` 已定义但 `CommandCenter.tsx` / `KeyboardShortcutsDialog.tsx` / `command_center_state.ts` 未记录并在关闭时调用 | 在 `command_center_state.ts` 维护焦点恢复回调（打开前检测 `composer_focused` / 触发源记录）；选中跳转或执行新面板命令时清空恢复回调，取消/Escape 关闭时异步恢复原焦点 |

### 2. Composer 附件（`paste.uris`、`onFileDrop`、`+` 菜单）与草稿持久化
| # | Paseo 参考行为（源码依据） | Lyrel 当前状态 | Slice E 修复目标 |
| :--- | :--- | :--- | :--- |
| E-5 | Windows Explorer 复制文件后在 Composer 按 `Ctrl+V`（`paste.uris`）读取并上传附件（`paseo/packages/app/src/attachments/read-desktop-file-bytes.gpui.ts`） | `RichComposer.tsx:handlePasteFiles` 仅处理 `paste.files`，完全忽略 `paste.uris` | 在 `attachments.ts` 新增纯 JS `decodeBase64ToBytes` 与图片 `dataUrl` 预览生成；`handlePasteFiles` 同时处理 `paste.files` 与 `paste.uris`（通过 `HostApi.readLocalFileBytes` 读取后走 `validate*` + `AttachmentTray` + `uploadAttachment`） |
| E-6 | 从 Windows Explorer / Finder 拖拽文件到 Composer 触发上传与拖拽高亮（`paseo/packages/app/src/composer/attachments/drop.ts`） | `RichComposer.tsx` 仅绑定应用内 `onDrop`，缺少 NSH 0.12 `onFileDrop` / `onFileDragEnter` / `onFileDragLeave` | 在 `RichComposer.tsx` 根容器接入 `onFileDragEnter` / `onFileDragLeave` / `onFileDrop`，支持桌面端 `e.uris`（`HostApi.readLocalFileBytes`）及 Web `e.files`，拖拽悬停时展示高亮边框并限制 20 MiB 上限 |
| E-7 | `AgentControls.tsx`（`paseoCompact`）左下角 `+` 附件菜单无缝选择图片 / 本地文件 / Issue/PR | `renderPlusMenu` 在 `disabled` 状态下未禁用菜单项，选图仅依赖 `fs/promises` | `AgentControls.tsx` 的 `renderPlusMenu` 透传 `disabled` 与 `focusable`，`RichComposer.tsx` 的 `onAttachPhoto`/`onAttachFile` 优先支持 `HostApi.readLocalFileBytes` 并回退 `fs/promises` |
| E-8 | 草稿文本、`@mentions`、附件与选项按 `(workspaceId, agentId | draftId)` 持久化并在启动/切换/失焦时可靠恢复（`paseo/packages/app/src/composer/draft/input-draft-core.ts`） | `RichComposer.tsx` 异步调用 `draftStore.hydrateFromStorage()` 后未订阅 hydration 完成事件，导致冷启动 `Storage.getItem` 返回后无法回填；`hydrate()` 还会覆盖用户加载期间的输入 | `draft_store.ts` 增加 `hydrationRevision()`、`isHydrated()`、`onHydrated()` 及 `dirtyKeys` 保护；`RichComposer.tsx` 监听 `hydrationRevision`，若当前会话尚未产生本地编辑则自动回填完整 `doc`（含 `@mentions`）、附件与选项，并在切换草稿及 `onFocusOut` 时立即刷盘 |

### 3. 系统通知与侧边栏 Unread / Attention 状态条
| # | Paseo 参考行为（源码依据） | Lyrel 当前状态 | Slice E 修复目标 |
| :--- | :--- | :--- | :--- |
| E-9 | Daemon 准确发出 `agent_attention_required`（`permission_request` / `finished` / `error`）与 `terminal_attention_required` 含 `workspaceId`、`title`、`body` | `crates/lyrel-daemon/src/notifications.rs` 中 `TerminalAttention` 未在顶层附带 `workspaceId` / `title` / `body`，`AgentUpdated` 未细化 `permission_request` 类型 | 补齐 `notifications.rs` 中 `TerminalAttention` 的顶层 `workspaceId`/`title`/`body` 字段、`PermissionRequested` 默认 `body` 及 `AgentUpdated` 的 `permission_request` 映射，并补充 Rust 单元测试 |
| E-10 | 前端启动 `NotificationService` 并订阅 `HostRuntime.onAgentAttentionRequired` / `onTerminalAttentionRequired`，窗口未聚焦或非当前工作区时弹出 Windows 桌面通知并同步未读角标（`paseo/packages/app/src/contexts/session-notifications.ts`） | `src/notifications/service.ts` 已实现本地通知与隐私遮罩，但从未接入 `HostRuntime` 提醒事件，也未检查 `NotificationEventPreferences` | 在 `service.ts` 增加 `shouldNotifyForEvent`、`handleAgentAttention`、`handleTerminalAttention` 与 `subscribeHostAttention`；在 `ShellWindow.tsx` / `AppShell.tsx` 接入 `getAppNotificationService().start()` / `hydrate()`、实时连接即刷 `presenceReporter` 及 `workspacesMirror()` 未读角标同步 |
| E-11 | 侧边栏工作区行前导状态条严格遵循 Paseo 优先级：`needs_input > failed > running > waiting > unread > idle`（`paseo/packages/app/src/utils/sidebar-agent-state.ts`、`status-icon.tsx`） | `Sidebar.tsx` 前导槽仅显示服务脚本健康度，未消费 `workspaceAttentionSignal` / `unread` / agent 运行态 | 在 `sidebar_view_store.ts` 实现 `resolveSidebarWorkspaceLeadingState` 与优先级常量；`Sidebar.tsx` 保留 `*-service-slot` 与 `*-service-alert` 兼容性的同时，按优先级渲染 `circle-alert` / `circle-x` / `StatusRing` / `clock` / 未读圆点 / 静止状态点（跨项目视图叠加于项目图标角标） |
| E-12 | 右键菜单提供 "Mark as unread"（`workspace.mark_unread.request`），点击打开/聚焦工作区时自动清除 unread/attention（`paseo/packages/app/src/hooks/use-workspace-read-state.ts`） | `Sidebar.tsx` 缺少 "Mark as unread" 菜单项，打开工作区未调用 `clearWorkspaceAttention` | 在 `Sidebar.tsx` 工作区上下文菜单新增 `t("notifications.markUnread")` 调用 `markWorkspaceUnread`；在 `Sidebar.tsx` 点击行与 `AppShell.tsx` `openWorkspace` / 路由激活且窗口可见时调用 `clearWorkspaceAttention`，并在 `AppShell.tsx` 接入 `workspaceMarkUnread` 命令 |

---

## 二、Stage 3 `WorkspaceScreen.tsx` 接线说明（供串行集成阶段使用）

1. **替换硬编码 macOS 符号**：
   `src/components/WorkspaceScreen.tsx` 中以下位置仍硬编码 `"⌘..."` / `"⇧⌘..."` 字符串，Stage 3 需统一改为 `formatShortcutLabel(commandBus.effectiveShortcut(...) ?? ...)`（在 Windows 渲染为 `Ctrl+...` / `Ctrl+Shift+...`）：
   - `WorkspaceScreen.tsx:3365`：`shortcut="⌘D"`（Split right）
   - `WorkspaceScreen.tsx:3373`：`shortcut="⇧⌘D"`（Split down）
   - `WorkspaceScreen.tsx:3950`：`shortcut: "⇧⌘A"`（New agent tab，对应 `COMMAND_IDS.agentNewTab` -> `mod+shift+a`）
   - `WorkspaceScreen.tsx:3957`：`shortcut: "⌘J"`（New terminal tab，对应 `COMMAND_IDS.terminalNewTab` -> Windows `mod+j`）
   - `WorkspaceScreen.tsx:3964`：`shortcut: "⇧⌘G"`（Diff tab，对应 `COMMAND_IDS.diffNewTab` -> `mod+shift+g`）
   - `WorkspaceScreen.tsx:3971`：`shortcut: "⇧⌘B"`（Browser tab，对应 `COMMAND_IDS.browserNewTab` -> `mod+shift+b`）
2. **焦点上下文与在场（Presence）精确同步**：
   - `WorkspaceScreen.tsx` 在切换内部活跃 Agent / Terminal 标签页时，可同步更新 `commandBus.setContextFlag("editor" | "diff", ...)` 及 `presenceReporter.reportFocus({ focusedAgentId, focusedTerminalId })`，避免仅在顶级路由为 `/agent/:id` 时才识别当前 Agent 焦点。
3. **打开工作区后自动清理 Attention**：
   - `AppShell.tsx` 已在 `openWorkspace` 和路由切换时调用 `clearWorkspaceAttention`；若 `WorkspaceScreen.tsx` 内部有直接切换激活标签或响应权限后的状态清理，保持只通过 `clearWorkspaceAttention` / `HostApi` 提交到 daemon。

---

## 三、修改文件与验证结果

### 1. 本次修改/新增的 Slice E 所属文件
- `crates/lyrel-daemon/src/notifications.rs`
- `src/components/command_center_state.ts`
- `src/components/CommandCenter.tsx`
- `src/components/KeyboardShortcutsDialog.tsx`
- `src/components/AppShell.tsx`
- `src/pages/ShellWindow.tsx`
- `src/components/Sidebar.tsx`
- `src/store/sidebar_view_store.ts`
- `src/store/sidebar_view_store.test.ts`
- `src/composer/attachments.ts`
- `src/composer/attachments.test.ts`
- `src/composer/AgentControls.tsx`
- `src/composer/draft_store.ts`
- `src/composer/draft_store.test.ts`
- `src/composer/RichComposer.tsx`
- `src/composer/rich_composer_e2e.test.tsx`
- `src/notifications/preferences.ts`
- `src/notifications/service.ts`
- `src/notifications/notifications.test.ts`
- `src/notifications/notifications_ui.test.tsx`
- `.scratch/paseo-devloop-parity/slice-e.md`

### 2. 验证命令与结果
- `cargo test -p lyrel-daemon --lib notifications`：`test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 114 filtered out`
- `nsh check`：`Checked lyrel-native (2.1s)`，Slice E 所属文件 0 个类型错误；非 Slice E 文件 `src/components/slice2_worktree_provider_e2e.test.tsx` 存在 5 个 `TS18047: 'app' is possibly 'null'`（因此整体 exit code 2）
- `nsh build`：`✓ Built App.tsx into .nsh\out (4.5 MB js, 17.2 MB bytecode, 269 assets, 804ms)`
- `nsh test src\store\sidebar_view_store.test.ts`：`✓ 6 tests: 6 passed, 0 failed (480ms)`
- `nsh test src\composer\attachments.test.ts`：`✓ 6 tests: 6 passed, 0 failed (467ms)`
- `nsh test src\composer\draft_store.test.ts`：`✓ 5 tests: 5 passed, 0 failed (484ms)`
- `nsh test src\notifications\notifications.test.ts`：`✓ 14 tests: 14 passed, 0 failed (521ms)`
- `nsh test src\composer\rich_composer_e2e.test.tsx`：`✓ 6 tests: 6 passed, 0 failed (28.2s)`，退出码 `0`
- `nsh test src\notifications\notifications_ui.test.tsx`：`✓ 6 tests: 6 passed, 0 failed (8.0s)`，退出码 `0`（注：完整 `App.tsx` 导航/卸载时仍有既有 `WorkspaceScreen`/`host_runtime.rs:5316,7682` 的 `HostApi is disposed` 后台 panic 日志，但不影响断言与进程退出）

### 3. 测试退出挂起根因诊断与 `shell.test.tsx` 检查记录
- **根因定位**：在本机 `PATH` 存在 `opencode.exe`（Scoop/Bun shim + `@opencode/cli` 子进程）时，带真实 `lyrel-daemon` 且触发 `listProviders` 的测试会由 `crates/lyrel-daemon/src/providers/opencode/service.rs` 拉起 `opencode.exe serve`。`DesktopDaemon.stop(home, false)` 停止 daemon 后，Windows 上未被连带终止的 `opencode.exe` 子进程仍在，导致 `nsh test` 阻塞等待管道 EOF/进程树退出（即便测试正文与 `nsh-app-lyrel-native-test.exe` 已结束）。
- **Slice E 范围修复**：在 `src/composer/rich_composer_e2e.test.tsx` 与 `src/notifications/notifications_ui.test.tsx` 的隔离 daemon 测试初始化中调用 `await api.setProviderPreferences({ provider: "opencode", enabled: false })`（跳过无关 `opencode serve` 探测），并在 `notifications_ui.test.tsx` 中显式 `app.dispose()` 及等待右键菜单关闭后再点击工作区行，两个文件均恢复毫秒/秒级干净退出（exit code 0）。
- **对 `src/components/shell.test.tsx` 的检查（只读，未修改）**：实测 `nsh test src\components\shell.test.tsx` 同样在全部用例打印后挂起（且其中 `Ticket 05 workspace switcher` 用例存在既有 `id:terminal-view` 5000ms 超时失败）；Stage 3 / Gate 阶段若需解决同类挂起，建议在 `crates/lyrel-daemon/src/providers/opencode/service.rs` 对 Windows 子进程或 `DesktopDaemon` 停服链路做进程树清理，或在非 OpenCode 用例的测试夹具中禁用 `opencode` 探测。
