# J08 Findings：Lyrel 实机与代码对账问题清单

## 确认需修复的问题

### `J08-F01`（高 · 快速切换工作区/提早清理时 `diffSubscribe` 异步退订因 `apiRef` 提前 dispose 而泄漏）
- **位置**：`src/components/WorkspaceScreen.tsx:838-885`
- **修复**：引入 `subscribeInFlight` 状态，在 in-flight 期间不提前 dispose `apiToClose`，交由 `.then()`/`.finally()` 完成 `diffUnsubscribe` 后再安全释放。

### `J08-F02`（高 · `EditorPanel` 冲突“Resolve with Agent”附件未同步写入 `draftStore`）
- **位置**：`src/editor/EditorPanel.tsx:655-666`
- **修复**：同步写入 `draftStore`（与 `review_handoff.ts` 一致），确保 `RichComposer` 实时显示冲突附件。

### `J08-F03`（中 · `DiffReviewPanel` 实时 Diff 刷新时无条件重置 `selectedFilePath`）
- **位置**：`src/diff/DiffReviewPanel.tsx:154-157`
- **修复**：当当前选中文件仍存在于新 Diff 文件列表中时保留 `selectedFilePath`，仅在文件已消失时置空。
