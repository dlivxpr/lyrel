# Slice A：Git 与 Worktree 生命周期（Paseo Parity 逆向原子清单与实施记录）

> **阶段**：Stage 2 · `slice-a`  
> **参考基准（只读）**：`paseo/packages/server/src/server/paseo-worktree-service.ts`、`workspace-archive-service.ts`、`paseo/packages/app/src/screens/new-workspace-screen.tsx`、`new-workspace/setup-model.ts`、`components/workspace-setup-dialog.tsx`、`components/branch-switcher.tsx`、`hooks/use-branch-switcher.ts`、`git/changes-toolbar/*`、`git/worktree-archive-warning.ts`、`components/worktree-setup-callout-policy.ts`  
> **严格只读边界**：不修改 `paseo/`、`~/.paseo`、不探测/连接端口 `6767`、`locales/*.yml` 仅复用既有词条。

---

## 一、逆向原子清单（R2.1 — Paseo vs Lyrel）

### 1.1 创建工作区与 Worktree 隔离（`NewWorkspaceScreen` / `WorkspaceSetupDialog` / `worktrees.rs` / `worktree_include.rs`）
- [x] **创建模式解耦**：`ProjectDirectory`（自动识别 `directory` / `local_checkout` / `worktree`）、`NewWorktree`（支持 `BranchOff` 新建分支与 `CheckOut` 检出已有分支）、`ExistingWorktree`（挂载外部已有 linked worktree，`backing = "external_worktree"`，归档永不删盘）。
- [x] **新建分支名实时校验与冲突预警**：
  - `NewWorkspaceScreen.tsx` 在选择 `NewWorktree` + `BranchOff` 时，输入新分支名触发防抖 `api.validateBranch(repoRoot, branch)` 实时校验。
  - 若分支名语法非法（`valid === false`），显示错误提示并禁用提交；若输入名与本地已有分支（`branchOptions`）或已有 worktree 占用分支（`worktreeOptions`）重名，显示分支冲突警告与提示。
  - `CheckOut` 模式下若所选 `baseRef` 已被另一 worktree 检出，给出冲突警告提示（`newWorkspace.baseRefCheckedOutWarning`）。
- [x] **`WorkspaceSetupDialog.tsx` 基准分支与模式选择**：
  - 不再硬编码 `baseRef: "HEAD"` 与 `branchAction: "branchOff"`。
  - 当 `creationMethod === "create_worktree"` 时自动拉取 `listBranchSuggestions` 与 `listWorktrees`，允许选择 `baseRef`、`branchAction`（`branchOff` / `checkOut`）及自定义 `branchName`（带防抖 `validateBranch` 校验与占用提示）。
- [x] **`.worktreeinclude` 拷贝与 Windows 路径规范化**：
  - `worktree_include.rs` 对源目录遍历、`git check-ignore --stdin -z`（`./` 前缀防 pathspec magic 注入）、`git ls-files -z` 已追踪检测、symlink/NTFS junction 拦截以及 `target_root` 父目录创建均统一处理 Windows `\` → `/` 与 `\\?\` 前缀。
  - `worktrees.rs` 与 `checkout_ops.rs` 统一规范化 Windows 路径分隔符并剥离 `\\?\` UNC/verbatim 前缀；修复 `worktree_lifecycle_e2e.rs` 中 `fs::canonicalize` 返回 `\\?\` 导致 `starts_with` 失败的问题。
- [x] **Worktree Setup 提示条（`WorktreeSetupCallout.tsx`）**：
  - 当激活工作区关联 Git 仓库且未配置 `worktree.setup` 时展示引导提示，支持持久化关闭（`Storage`）。

### 1.2 分支切换、Git 操作与实时状态同步（`ChangesSidePane` / `BranchSwitcher` / `GitActionsSplitButton` / `checkout_ops.rs`）
- [x] **Daemon 变更即时广播（`checkout_status_update`）**：
  - `checkout_ops.rs` 在所有 Git 变更操作完成后（`commit`、`merge`、`merge_from_base`、`pull`、`push`、`discard_changes`、`switch_branch`、`rename_branch`、`stash_save`、`stash_pop`、`lyrel.checkout.stage`、`lyrel.checkout.unstage`），立即通过 `state.git_runtime_store.bump_revision_for_cwd`（关联所有引用该 `cwd` 的活跃 `workspace_id`）调用 `state.broadcast_checkout_status_update`，向在线 WebSocket 会话实时推送最新 `revision` 与状态摘要。
- [x] **`ChangesSidePane.tsx` 实时刷新与 Scope 同步**：
  - 订阅 `subscribeCheckoutChanges`（匹配 `hostId` 与 `workspaceId` 或规范化后的 `cwd`），收到 `checkout_status_update` 推送后自动刷新文件树、分支列表、Commits 与 Diff 快照。
  - 与 `code_workflow_store` 的 `setActiveDiffScope` / `getActiveDiffCompareKey` 双向同步 compare scope（`all` ↔ `working_tree`、`uncommitted` ↔ `unstaged`、`committed` ↔ `staged`），并读写对应 compare key 的 `gitDiff` 快照。
  - 在 `ChangesSidePane` 头部提供快速「创建分支 / 切换分支」动作：支持内联打开快速创建分支输入框（带实时 `validateBranch` 校验，回车或点击创建并切换），以及一键跳转完整分支面板。
  - 点击/双击变更文件行时同步更新 `setDiffFocusTarget(workspaceId, { path, section, nonce })` 并完整透传 `{ path, section, pinned }` 给 `onOpenFileDiff`（不破坏现有回调签名）。
  - 每次 stage / unstage / discard / commit / 分支切换后自动触发刷新与 `onGitChanged`。
  - 路径统一经 `git_utils.ts` `normalizeGitRelPath` / `normalizeRelPath` 规范化为 POSIX `/`。
- [x] **`BranchSwitcher.tsx` 与 `GitActionsSplitButton.tsx`**：
  - `BranchSwitcher.tsx` 订阅 `subscribeCheckoutChanges` 自动响应外部 Git 状态或 `ChangesSidePane` 操作引发的变化；防抖 `validateNewBranch` 并检出分支占用冲突；统一错误横幅 `role="alert"`、关闭与重试恢复按钮。
  - `GitActionsSplitButton.tsx` 支持可选的 `checkout_status_update` 触发回调及内联错误兜底提示（当调用方未传入 `onError` 时也能以 `role="alert"` 呈现错误与关闭入口），保持对既有 15 项 `policy.ts` 动作、分隔线与 pending spinner 的 100% 兼容。

### 1.3 安全归档与 Windows Worktree 清理（`worktrees.rs` / `WorkspaceArchiveFlow.tsx`）
- [x] **三类 `WorkspaceBacking` 安全归档与 Windows 文件锁加固**：
  - `ExternalDirectoryBacking` 永不删除物理目录。
  - `WorktreeBacking` 归档前先写 `refs/lyrel/kept-commits/<sha>` 防 `git gc` 回收，且在删除前检查未提交更改与嵌套 worktree。
  - Windows 下 `git worktree remove --force` 若因只读文件属性（如 `.git` 对象包）或瞬时句柄占用（ConPTY/Watcher 刚释放）失败，先清除目标目录树只读属性（严格跳过符号链接/junction 重解析点）并带短退避重试（最多 3 次）；若仍失败则忠实记录 `directoryLeftBehind = true` 与 `leftBehindReason`，且保证 `refs/lyrel/kept-commits/<sha>` 完好无损。
- [x] **`WorkspaceArchiveFlow.tsx` 脏状态检查与残留指引**：
  - 归档前调用 `inspectArchive` 展示精确的脏文件统计（tracked / untracked 数量及样本路径预览）、嵌套 worktree 阻断提示，以及 `directoryLeftBehind` 提示与 `refs/lyrel/kept-commits/` 恢复入口。
  - 归档成功后清理客户端 worktree 相关瞬态状态（或通知父级）。

### 1.4 快捷键、空状态与错误恢复细节
- [x] **空状态**：`ChangesSidePane` 无变更时展示 `explorer.changes.emptyTitle`；无提交历史时展示 `workspace.git.diff.commits.empty`；`BranchSwitcher` 无 stash 时展示 `editorPanel.branchSwitcher.stashEmpty`；`ArchivedWorkspacesDialog` 无归档时展示 `shell.archive.empty` / 筛选无结果展示 `forgePanel.archive.filteredEmpty`。
- [x] **错误恢复**：所有 Git 操作失败均有可关闭的 `role="alert"` 错误横幅或反馈条；`BranchSwitcher` 提供「Refresh status」重试；`ChangesSidePane` 提供头部 Refresh 按钮清除错误；`WorkspaceArchiveFlow` 提供「Refresh」与「Retry / Inspect recovery」。
- [x] **快捷键与焦点**：`ArchivedWorkspacesDialog` 入栈 `commandBus.pushOverlay` 响应 `Escape` 关闭；`ChangesSidePane` 快速新建分支支持 `Enter` 提交与 `Escape` 取消。

---

## 二、待 Stage 3（`integration` · `WorkspaceScreen.tsx`）接线说明

Slice A 严禁修改 `src/components/WorkspaceScreen.tsx`。以下接线建议供 Stage 3 串联时使用：
1. **`ChangesSidePane` 的 `onOpenFileDiff` 与 Diff 焦点定位**：
   - `WorkspaceScreen.tsx` 当前为 `onOpenFileDiff={() => openUtilityTab("diff", t("shell.dock.diffTab"))}`。`ChangesSidePane` 现已直接调用 `setDiffFocusTarget(props.workspaceId, { path, section, nonce })` 并把 `{ path, section, pinned }` 传给 `onOpenFileDiff`，Stage 3 只需确保打开 `"diff"` 标签页并让 `DiffReviewPanel` 读取 `getDiffFocusTarget(ws.workspaceId)`（或显式透传 `target`）。
2. **Scope 联动**：
   - `ChangesSidePane` 已通过 `setActiveDiffScope(wsId, scope)` 与 `getActiveDiffCompareKey(wsId)` 写入对应 compare key 的 `gitDiff` 快照；Stage 3 在 `WorkspaceScreen.tsx` 向 `DiffReviewPanel` 传入 `getGitDiff(resolveServerId(), ws.cwd, getActiveDiffCompareKey(ws.workspaceId))` 即可自动实现 Changes 与 Diff 范围同步。
3. **快速跳转 BranchSwitcher**：
   - `ChangesSidePane` 已内置内联快速创建分支与分支切换 `Select`；若 Stage 3 希望在 `ChangesSidePane` 中提供跳转至完整 `branches` 面板的按钮，可传入可选 prop `onOpenBranchManager={() => openUtilityTab("branches", t("shell.dock.branchesTab"))}`。
4. **Archive 前清理终端/文件观察者句柄**：
   - `WorkspaceScreen.tsx` 在触发 `runSafeArchiveWorkspaceFlow` 时，建议先停止当前工作区的目录/终端活跃监听再执行归档，配合 `worktrees.rs` 的只读属性清理与重试机制确保 Windows 零残留。

---

## 三、修改文件与验证证据

### 3.1 修改清单（严格限于 Slice A 分配文件）
- Rust（`crates/lyrel-daemon`）：
  - `crates/lyrel-daemon/src/worktrees.rs`：Windows `\\?\` 剥离与 `/` 规范化、`clear_readonly_attributes_recursive` + `make_path_writable`（严格跳过 symlink/reparse 点）、`remove_dir_all_with_windows_hardening` / `remove_worktree_with_windows_hardening` 重试与 `directoryLeftBehind` 忠实上报、保留 `refs/lyrel/kept-commits/<sha>`，新增 Windows 路径与只读清理单元测试。
  - `crates/lyrel-daemon/src/worktree_include.rs`：`source_root`/`target_root` 剥离 `\\?\`、`parse_patterns` 规范化 `\`→`/`、Windows `.worktreeinclude` 拷贝与跳过统计单元测试。
  - `crates/lyrel-daemon/src/checkout_ops.rs`：`validate_checkout_cwd` / `validate_repo_relative_path` Windows 路径与 traversal 防护、所有变更类 RPC（`commit`/`merge`/`merge_from_base`/`pull`/`push`/`discard_changes`/`switch_branch`/`rename_branch`/`stash_save`/`stash_pop`/`lyrel.checkout.stage`/`lyrel.checkout.unstage`）后立即调用 `refresh_and_broadcast_checkout_status` 触发 `SharedDaemonState::broadcast_checkout_status_update`，新增 3 个单元测试。
  - `crates/lyrel-daemon/tests/worktree_lifecycle_e2e.rs`：修复 `worktree_isolation_decoupling_discovery_and_external_preservation` 在 Windows 下因 `fs::canonicalize` 返回 `\\?\` 前缀导致 `starts_with` 失败的问题（改用 `resolve_best_effort`）。
- TSX / TS：
  - `src/editor/git_utils.ts`：新增并导出 `normalizeGitRelPath`，在 `parseCheckoutStatus` 中规范化 Windows 相对路径与 `\\?\` 前缀。
  - `src/git/policy.test.ts`：新增 Windows 相对路径与 `parseCheckoutStatus` 规范化单元测试。
  - `src/components/NewWorkspaceScreen.tsx`：接入防抖 `api.validateBranch` 实时分支名校验、本地分支/已有 worktree 分支冲突预警及提交前校验兜底，并避免异步加载分支列表时重建内联分支输入框。
  - `src/components/WorkspaceSetupDialog.tsx`：支持 `baseRef` 基准分支选择、`branchAction`（`branchOff`/`checkOut`）选择及带实时 `validateBranch` 校验的分支名输入；将 `resolveApi` 延后至防抖回调内获取并确保异常/取消路径无 `HostApi` 泄漏。
  - `src/diff/ChangesSidePane.tsx`：订阅 `subscribeCheckoutChanges` 实时响应 `checkout_status_update`；使用单飞行合并器（`activeRefreshPromise` / `pendingRefresh`）防 Windows 并发 git 进程风暴并仅在分支或 `HEAD` 变更时刷新静态分支/提交；双向同步 `setActiveDiffScope` / `getActiveDiffCompareKey`；新增头部内联「Create branch...」动作（含实时 `validateBranch`）与 `onOpenBranchManager` 入口；点击文件时更新 `setDiffFocusTarget` 并透传 `{ path, section, pinned }`；修复 `renderChangeRow` 与 stage/unstage/discard 的 `busyOp` 响应式绑定。
  - `src/editor/BranchSwitcher.tsx`：订阅 `subscribeCheckoutChanges` 自动刷新；防抖分支校验增加同分支占用检测；对齐 `role="alert"` 错误恢复横幅与重试/关闭。
  - `src/git/GitActionsSplitButton.tsx`：支持可选 `hostId`/`workspaceId`/`cwd`/`onCheckoutStatusUpdate` 自动订阅及内联 `role="alert"` 错误兜底提示。
  - `src/components/WorkspaceArchiveFlow.tsx`：补全脏文件样本路径展示、`directoryLeftBehind`/`leftBehindReason` 提示与 `clearWorkspaceOwnedState` 清理。
  - `src/editor/editor_branch_e2e.test.tsx`：新增 Windows 1280x800 下 `BranchSwitcher` 防抖碰撞校验与错误横幅重试/关闭回归用例。
  - `src/components/slice2_worktree_provider_e2e.test.tsx`：新增 Windows 1280x800 E2E 用例覆盖 `NewWorkspaceScreen` 实时 `validateBranch`、`ChangesSidePane` 在 `checkout_status_update` 下的实时刷新、unstage/stage/commit/discard、头部快捷建分支、scope 切换及干净 worktree 归档。

### 3.2 验证命令与实测结果
- `nsh check`：通过（`Checked lyrel-native (1.6s)`、`No type errors in .`、exit 0）。
- `nsh build`：通过（`Built App.tsx into .nsh\out`、exit 0）。
- `cargo clippy -p lyrel-daemon --lib --test worktree_lifecycle_e2e -- -D warnings`：通过（0 warnings、exit 0）。
- `cargo build -p lyrel-daemon`：通过（exit 0）。
- `cargo test -p lyrel-daemon --lib worktrees`：6 passed, 0 failed（5.34s、exit 0）。
- `cargo test -p lyrel-daemon --lib worktree_include`：1 passed, 0 failed（2.10s、exit 0）。
- `cargo test -p lyrel-daemon --lib checkout_ops`：3 passed, 0 failed（1.38s、exit 0）。
- `cargo test -p lyrel-daemon --test worktree_lifecycle_e2e`：4 passed, 0 failed（19.38s、exit 0）。
- `nsh test src\git\policy.test.ts`：5 passed, 0 failed（468ms、exit 0）。
- `nsh test src\editor\editor_branch_e2e.test.tsx`：4 passed, 0 failed（24.2s、exit 0）。
- `nsh test src\components\slice2_worktree_provider_e2e.test.tsx`：3 passed, 0 failed（1m 22s、exit 0：`Desktop 1280x800 E2E` 22.4s、`Mobile iOS & Android` 12.0s、`Windows 1280x800 E2E` 47.4s）。

