# J03 Findings：Lyrel 实机对账问题清单

- **基线证据截图**：
  - `evidence/j03-lyrel-before-new-ws-dialog.jpg`
  - `evidence/j03-lyrel-before-ws-created-stuck.jpg`
- **实测通过项**：目录工作区、`New worktree`（自动加载分支 `feature/sample` 并创建 `parity-wt-1`）、`Existing worktree`（自动发现 `main` / `feature/sample 外部` / `parity-wt-1 受管`）后端链路均可执行。

## 确认需修复的问题

### `J03-F01`（高 · 创建/附加工作区成功后 `NewWorkspaceDialog` 滞留且不跳转到新工作区）
- **位置**：`src/components/AppShell.tsx:885-904`、`src/composer/ProjectWorkspaceDialogs.tsx`
- **现象**：无论创建纯目录工作区还是新建 Worktree，完成后模态框停留在原处显示 `"工作区已创建：..."`，既不关闭弹窗也不自动打开新工作区。
- **修复**：在 `AppShell.tsx` 的 `onWorkspaceCreated` 回调中自动关闭 `NewWorkspaceDialog`、记录选中工作区并导航至 `{ kind: "workspace", hostId, workspaceId }`。

### `J03-F02`（高 · 多 Host 场景 `NewWorkspaceDialog` 丢失 `hostId`）
- **位置**：`src/components/AppShell.tsx:497-513, 845-848, 885-895`
- **现象**：`NewWorkspaceScreen` 打开 `NewWorkspaceDialog` 时未传递选中的 `hostId`，导致多 Host 时弹窗绑定首个连接 Host 而非用户选中的 Host。
- **修复**：通过 `newWorkspaceHostIdSignal` 传递选中 `hostId`，按 `hostId` 解析 `HostApi` 与项目列表。

### `J03-F03`（中 · `NewWorkspaceScreen` 从项目 `+` 切回全局 `+` 时 `selectedProjectId` 不重置）
- **位置**：`src/components/NewWorkspaceScreen.tsx:169-176`
- **现象**：`if (incoming !== null)` 守卫导致点击侧栏顶部全局 `新建工作区` 按钮（传入 `null`）时，主区仍然黏滞在上一个项目。
- **修复**：允许 `initialProjectId` 变为 `null` 时同步清空 `selectedProjectId`。

### `J03-F04`（低 · Windows 混合 `/` 与 `\` 路径在 `relative_inside_root` 中的边界）
- **位置**：`crates/lyrel-daemon/src/file_guard.rs:305-324`
- **现象**：Windows 下 `git worktree list` 返回 `C:/...` 风格斜杠，而 `resolve_best_effort` 返回 `C:\...`，若未归一化分隔符可能导致 `relative_inside_root` 误判。
- **修复**：在 Windows `#[cfg(windows)]` 分支中先统一将 `/` 转为 `\` 再比较前缀，并补充 Rust 单元测试。
