# Slice B：Diff Review 与代码上下文回传（Paseo Parity 逆向原子清单与实施记录）

> **阶段**：Stage 2 · `slice-b`  
> **参考基准（只读）**：`paseo/packages/app/src/git/diff-pane.tsx`、`paseo/packages/app/src/git/changes-toolbar/diff-tab-toolbar.tsx`、`paseo/packages/app/src/components/diff-viewer.tsx`、`paseo/packages/app/src/panels/diff-panel.tsx`、`paseo/packages/app/src/panels/diff-panel-content.tsx`、`paseo/packages/app/src/panels/use-add-file-to-chat.ts`、`paseo/packages/app/src/review/surface.tsx`、`paseo/packages/app/src/review/feedback/surface.tsx`、`paseo/packages/app/src/review/feedback/use-feedback.ts`、`paseo/packages/server/src/server/utils/diff-highlighter.ts`  
> **严格只读边界**：不修改 `paseo/`、`~/.paseo`、不探测/连接端口 `6767`；不修改 `src/store/code_workflow_store.ts`、`src/ui/code/index.ts`、`locales/*.yml` 与 `.nsh/types/lyrel-native.d.ts`。

---

## 一、逆向原子清单（R2.1 — Paseo vs Lyrel）

### 1.1 目标文件定位与导航（`DiffFocusTarget`）
- [x] **点击变更文件精准定位（`focusPath` / `nonce`）**：
  - 对照 Paseo `ChangesPanel` -> `openPreferredTarget({ kind: "working_diff", focusPath, focusRequestId })` 与 `useDiffDocumentFocusState`。
  - `DiffReviewPanel.tsx` 消费 `code_workflow_store.ts` 的 `getDiffFocusTarget(workspaceId)`：当 `nonce` 推进且目标文件在快照/补丁中就绪时，自动清除不匹配的单文件过滤、清除该文件的折叠态并调用 `diffRef.expandFile(match.path)`，再依据是否携带 `line` 调用 `diffRef.revealLine("new", line - 1, { path: match.path, vertical: "center" })` 或 `diffRef.scrollToFile(match.path)`。
  - 若目标 `section`（如 `staged` vs `unstaged`）与当前 `activeScope` 冲突导致文件不在当前视角内，自动切换 `setActiveDiffScope(workspaceId, "all")` 后完成定位。
  - 同步维护 `focusedFilePath` 视觉高亮标识（文件头背景高亮、文件条高亮及 `diff-focused-file` 状态展示）。

### 1.2 Scope 与 Compare Key 同步（`all | uncommitted | committed`）
- [x] **与 `ChangesSidePane` 共享 Compare Scope**：
  - 对照 Paseo `ChangesSurface` 与 `ChangesToolbar` 共享 compare mode。
  - `DiffReviewPanel.tsx` 接入 `getDiffCompareOverride(workspaceId)`、`getActiveDiffCompareKey(workspaceId)` 与 `setActiveDiffScope(workspaceId, scope)`，并在工具栏提供 `diff-scope-select`（`diff.allChanges` / `diff.uncommitted` / `diff.committed`）及 `onScopeChange` 回调。
  - 当调用方未显式传入 `snapshot` 且提供 `serverId` + `cwd` 时，自动按 `getActiveDiffCompareKey(workspaceId)` 从 `code_workflow_store` 读取对应 `DiffSnapshotDto`（并向默认 key 回退兼容）。

### 1.3 Inline / Side-by-Side 切换、折叠状态保持与键盘导航
- [x] **Inline（Unified）与 Side-by-Side（Split）模式切换**：
  - 桌面端默认 `split`、移动端默认 `unified`，通过 `diff-layout-toggle` 切换并支持 `onLayoutChange` 通知，切换期间不丢失快照及折叠状态。
- [x] **单文件折叠/展开状态持久化**：
  - 对照 Paseo `ChangesSurface` 的 `collapsedFilePaths` 与 `DiffDocument` 的 `collapseState`。
  - `DiffReviewPanel.tsx` 监听 `DiffView.onFileToggle` 并按 `workspaceId` 记录折叠文件路径集合；当 `layout` 切换或 `snapshot` 刷新后自动重新应用 `diffRef.collapseFile(...)`（除非被新的 `DiffFocusTarget` 主动展开）。
  - 文件头按钮暴露 `accessibilityState={{ expanded: !file.collapsed }}`，支持键盘聚焦与回车/空格切换。
- [x] **折叠上下文 Hunk 展开与 Hunk 跳转**：
  - 工具栏 `diff-expand-toggle`（保持固定宽度 `min-w-28` 防文本切换抖动）调用 `diffRef.expandAll()` / `diffRef.collapseAll()`。
  - `renderSeparator` 在 `sep.lines > 0` 时调用 `diffRef.expand(sep.gap, "all")` 展开隐藏上下文行。
  - `DiffOverviewRuler` 基于 `hunkBounds` / `onScroll` 绘制 Hunk 刻度条与当前视口框，点击刻度条通过 `diffRef.goToHunk(index)` 跳转。
- [x] **键盘导航闭环**：
  - `DiffView.tsx` 透传 `focusable`、`onFocusIn`、`onFocusOut`（不改动 `src/ui/code/index.ts` 任何导出符号）。
  - `DiffReviewPanel.tsx` 在面板聚焦且未处于行内评论输入框时，绑定 `Alt+Down` / `F7`（下一 Hunk）、`Alt+Up` / `Shift+F7`（上一 Hunk）与 `Escape`（清除当前行选区）；行内评论编辑器内保持 `Mod+Enter` 保存、`Escape` 取消。

### 1.4 语法高亮与 Windows 路径规范化（Rust + TSX）
- [x] **Windows 路径前缀剥离与扩展名解析（`diff_service.rs`）**：
  - 新增 `strip_windows_verbatim_prefix`、`normalize_diff_cwd_key`、`normalize_diff_rel_path` 与 `syntax_extension_for_path`，统一将 `\` 转为 `/`、剥离 `\\?\` / `\\?\UNC\` / `//?/` / `//./` 前缀，并从规范化后的**文件名 basename** 提取扩展名（避免父目录含 `.` 如 `C:\repo.v1\README` 误判扩展名），补充 `mts` / `cts` TS 高亮支持，确保 Windows 路径下的 diff 稳定输出 `0x40`–`0x42` UTF-16 语法高亮 runs。
- [x] **UTF-16 Run 对齐与多 Hunk 组装验证（`diff_assembler.rs` & `diff_projection.ts`）**：
  - `diff_assembler.rs` 的 `normalize_dir_key_cwd` 同样剥离 `\\?\` / `\\?\UNC\` 前缀，并对 `entry.path`、`entry.old_path`、`file.path`、`end.omitted` 规范化 `\` → `/` 保证增量缓存命中。
  - 验证包含 emoji（代理对，2 个 UTF-16 码元）、中文与 ASCII 的多 Hunk 二进制帧在 `DiffStreamAssembler` 中与 `content.encode_utf16().count()` 严格对齐，并经 `diffFileBodyToDecorations` 精确映射为 `DiffView` 的 0-based `DiffDecoration`。
  - `diff_projection.ts` 的 `normalizeDiffPath` 同步支持剥离 `\\?\` / `//?/` / `./` 前缀。

### 1.5 行选区浮动操作栏、整文件回传与 Draft 目标兜底
- [x] **格式化片段与整文件 Diff 回传（`review_handoff.ts`）**：
  - 新增 `formatDiffSelectionSnippet(...)`：生成带文件名、side 与行号范围、动态反引号围栏（内容含 ```` ``` ```` 时自动升级围栏长度）及语言标识的 Markdown 代码片段。
  - 新增 `formatFileDiffHandoff(...)`：生成带文件名、变更类型与 `+N / -M` 统计的 Markdown `diff` 代码块。
  - 新增 `resolveReviewComposerTarget(...)` 与 `packageDiffSnippetToComposer(...)`：封装 `text_snippet` 附件写入 `code_workflow_store` 与 `draftStore`（保持既有 `packageReviewDraftsToComposer` 在缺少 `agentOrDraftId` 时返回 `null` 的向后兼容契约）。
- [x] **行选区浮动操作栏（`DiffReviewPanel.tsx`）**：
  - 接线 `DiffView.onLineSelectionChange`，结合 `diffRef.lineInfo`、`diffRef.selectedText`、`diffRef.files`（带异步序列防陈旧竞态及文本兜底提取），在选区非空时于底部展示浮动操作栏 `diff-selection-action-bar`：
    - **Add to chat**（`workspace.fileActions.addToChat`）：将选中代码行打包发送至 Composer 附件栏。
    - **Add review comment**（`review.comment.add`）：直接在该选区末尾行打开行内评审评论输入框。
    - **清除选区**（`diff-selection-clear` / `Escape`）。
  - 工具栏提供整文件回传按钮 `diff-send-file-to-chat`（`workspace.fileActions.addToChat`），支持一键将当前/聚焦文件的完整 diff 发往 Composer。
- [x] **`draft` Composer 无 Agent 会话兜底**：
  - 修复 `reviewTarget` 为 `linkedSignal(() => props.agentOrDraftId?.trim() ?? "")`，避免切换工作区时保留旧 `agentId`。
  - 当 `agentOrDraftId` 为 `undefined`（首条消息尚未创建 Agent 会话前）时，通过 `resolveReviewComposerTarget(reviewTarget(), props.draftComposerId)` 解析为 `props.draftComposerId` 或 `"draft"`，并新增可选回调 `onSendToComposer?: (handoff: DiffComposerHandoff) => Promise<void> | void`；底部浮动发送胶囊 `diff-floating-feedback-pill` 与片段/整文件回传在 `draft` 状态下均可正常启用并送达 `draftStore`。

### 1.6 空状态、错误态与大文件降级
- [x] **空状态**：无变更时展示 `Empty`（`diff-empty-state`）并隐藏工具栏，与 Paseo 保持一致。
- [x] **错误态**：快照返回 `errorMessage` 时展示 `diff-error-banner`；`onLoadEntryOnDemand` 失败时在 `DiffFallbackCard` 展示内联错误与 `Retry` 按钮；行内评论空提交展示 `review-add-error`。
- [x] **大文件 / Omitted / Binary 降级**：通过 `DiffFallbackCard` 延迟渲染正文，支持手动触发 `Load on demand`（含竞态保护与非文本 Binary 提示）。

---

## 二、修改清单与验证证据

### 修改文件（均在 `slice-b` 独占边界内）
- `crates/lyrel-daemon/src/diff_service.rs`
- `ext/lyrel-native/src/diff_assembler.rs`
- `src/diff/diff_projection.ts`
- `src/diff/diff_projection.test.ts`
- `src/diff/review_handoff.ts`
- `src/diff/DiffReviewPanel.tsx`
- `src/diff/DiffReviewFixture.tsx`
- `src/diff/diff_review_e2e.test.tsx`
- `src/ui/code/DiffView.tsx`
- `.scratch/paseo-devloop-parity/slice-b.md`

### 验证记录
- `cargo test -p lyrel-daemon --lib diff_service`：通过（2 passed, 0 failed）。
- `cargo test --manifest-path ext\lyrel-native\Cargo.toml --lib diff_assembler`：通过（4 passed, 0 failed）。
- `nsh test src\diff\diff_projection.test.ts`：通过（9 passed, 0 failed）。
- `nsh test src\diff\diff_review_e2e.test.tsx`：通过（8 passed, 0 failed，含 `platform: "windows"` `1280x800` 下 `DiffFocusTarget` 展开定位、Scope 同步、单文件折叠持久化、行选区浮动操作栏回传及 `draft` Composer 兜底）。

---

## 三、待 Stage 3（`integration` · `WorkspaceScreen.tsx`）接线说明

Slice B 严禁修改 `src/components/WorkspaceScreen.tsx`。以下接线要点供 Stage 3 总装使用：
1. **传递 `ChangesSidePane` 的文件定位与 Scope**：
   - `WorkspaceScreen.tsx` 中 `ChangesSidePane` 的 `onOpenFileDiff` 可保留打开 `"diff"` 标签页（`ChangesSidePane` 已调用 `setDiffFocusTarget(ws.workspaceId, { path, section, nonce })`）；若从外部触发定位也可调用 `setDiffFocusTarget(ws.workspaceId, ...)`。
   - 在 `WorkspaceScreen.tsx` 的 diff 订阅 `effect` 中，监听 `getDiffCompareOverride(wsId)` / `getActiveDiffCompareKey(wsId)`，并使用 `getGitDiff(resolveServerId(), ws.cwd || ".", getActiveDiffCompareKey(ws.workspaceId))` 传入 `DiffReviewPanel`（或直接向 `DiffReviewPanel` 传入 `serverId={resolveServerId()}` 与 `cwd={ws.cwd}` 且省略 `snapshot`）。
2. **`draft` Composer 联动（无活跃 Agent 时）**：
   - `WorkspaceScreen.tsx` 可向 `DiffReviewPanel` 传入：
     - `draftComposerId={activeDraftTabId()}`（当前工作区中首个或激活的 `kind === "draft"` 标签页 `tab.id`，否则回退 `"draft"`）
     - `onSendToComposer={(handoff) => ...}`：在回调中刷新对应 `composers().get(`${wsKey()}:${handoff.targetId}`)?.reloadDraft()`（或聚焦到对应的 `agent` / `draft` 标签页；若当前工作区既无 `agent` 也无 `draft` 标签页，可自动打开或切换至新建 `draft` 标签页后再调用 `reloadDraft()`）。
3. **保持 `src/ui/code/index.ts` 与 `src/diff/index.ts` 稳定**：
   - 若 Stage 3 需在 `WorkspaceScreen.tsx` 中直接引用 `DiffComposerHandoff` 类型或 `formatDiffSelectionSnippet` / `formatFileDiffHandoff`，请从 `../diff/review_handoff` 导入（Stage 2 遵守冻结规则，未修改 `src/diff/index.ts` 与 `src/ui/code/index.ts`）。
