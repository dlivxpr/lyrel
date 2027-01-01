# Slice C：文件树与代码编辑器（File Tree & Code Editor）实施与验收清单

> **状态**：`completed`（Stage 2 并行切片已完成自测）  
> **对照基准**：`paseo/`（只读参考）  
> **目标平台**：Windows 桌面端（`1280x800`，POSIX `/` 相对路径不变量，`\\?\` 前缀剥离，CRLF/LF 保留）

---

## 一、R2.1 逆向行为清单（`paseo/` vs Lyrel）

对照 `paseo/packages/app/src/file-explorer/`、`paseo/packages/app/src/file-panels/`、`paseo/packages/app/src/screens/workspace/`、`paseo/packages/app/src/workspace/file-actions/`、`paseo/packages/server/src/utils/directory-suggestions.ts` 与 `paseo/packages/server/src/server/session/files/`，拆解原子能力清单：

### 1. 实时目录树（Live Directory Tree）
1. **外部变更自动刷新**：终端、Agent 或 OS 文件管理器创建/重命名/删除/修改工作区文件后，Explorer `Files` 树自动刷新可见展开目录及 Git 变更状态，无需手动点击刷新按钮。
   - *Paseo 参考*：`workspace-files-session.ts` + `directory-listings.ts`（`reloadExplorerDirectoryBatch`、`listingGeneration`、`reuseUnchangedEntries`、`ENOENT` 目录清理）。
   - *Lyrel 实现*：通过 Baseline `HostApi.subscribeDirectoryWatch(cwd, "")` + `subscribeDirectoryChanges` / `HostRuntime.onDirectoryUpdate` 在 `ExplorerSidebar.tsx` / `explorer_service.ts` 监听 `lyrel.fs.directory.update`，对受影响且当前可见/已展开目录执行防抖批量刷新；若已展开目录被外部删除（`not_found`/`ENOENT`），清除其缓存节点；卸载或切换工作区时取消监听并调用 `unsubscribeDirectoryWatch`。
2. **路径规范化与安全边界**：前端传入 `fs_service` 的相对路径统一将 `\` 转为 `/` 并剥离 `./` 前导；Rust `fs_service.rs` 保留 `resolve_relative_inside_cwd` 对 `..`、NUL、反斜杠、`client-keypair.json*`、`$LYREL_HOME` 及符号链接逃逸的硬拒绝，同时在 `resolve_cwd` 与根路径比较中剥离 Windows `\\?\` 规范化前缀。
3. **文件树右键“添加到对话”（Add to chat）**：文件/文件夹右键菜单提供 `Add to chat`（复用 `workspace.fileActions.addToChat`），向激活的 Composer 注入 `@relative/path` 引用。

### 2. 全局快速打开（Quick-Open `Ctrl+P`）
1. **全仓深层文件模糊检索**：不局限于前 24 个目录 / 1500 项，支持递归模糊搜索深层嵌套文件，同时跳过 `.git`、`node_modules`、`target`、`.nsh` 及 `.gitignore` 规则。
   - *Paseo 参考*：`paseo/packages/server/src/utils/directory-suggestions.ts`（多级匹配优先级：精确 0 / 前缀 1 / 子串 2 / 路径子串 3 / 模糊子序列 4，Windows 禁用目录 mtime 缓存校验）。
   - *Lyrel 实现*：Rust `directory_suggestions.rs` 补齐第 4 级模糊子序列匹配（含扩散度评分）、Windows `\` -> `/` 规范化及扩展 `.gitignore` 规则（`**/*.ext`、`prefix/**`、`prefix/*`）；前端 `command_center_search.ts` 提供 `searchQuickOpenFiles` / `mergeQuickOpenEntries`，优先查询 `HostApi.directorySuggestions` 并与当前打开标签页 + MRU 文件合并去重，在接口不可用或失败时优雅降级到目录遍历。

### 3. 多标签 Preview / Pin、精确 `line:col` 跳转、脏点 `●` 与容器快捷键（锁定 Option A）
1. **单 DockArea `"editor"` 标签页承载 `<EditorPanel hideTabBar={false} />`**：
   - *Preview vs Pin*：文件树单击以斜体预览标签（`pinned: false`）打开，下次单击替换现有未固定预览标签；双击文件树条目、双击编辑标签页或开始编辑内容均将其固定（`pinned: true`）。被替换的未固定预览缓冲区及时取消 `fs.file.subscribe` 订阅。
   - *脏状态同步与可见 `●` 点*：`EditorPanel` 标签栏渲染可见 `●` 指示器（保留 `editor-tab-dirty-${path}` `testID`），并同步调用 `setEditorDirty(workspaceId, path, dirty)` 供外层 DockArea / 集成层使用。
   - *精确 `line:col` 跳转与光标定位*：支持 `code_workflow_store.ts` 的 `EditorJumpTarget`（`path`, `line`, `column`, `preview`, `nonce`）以及既有 `openFilePath` / `jumpToLine` 属性；文件加载完成且 `<Editor>` 挂载 `ref` 后，先切换 Markdown 到源码视图（如适用），再将 1-based `line:col` 钳位并定位滚动与光标选区（`goToLine` + `setSelections`）。
   - *容器作用域 `Ctrl+S` / `Ctrl+F`（via `appKeymap` / `commandBus`）*：在 `EditorPanel` 根容器绑定 `onFocusIn` / `onPressDown` / `onFocusOut` 并在 `<Editor onFocus>` 与 `handleEditorChange` 同步维护 `containerFocused`；在 `containerFocused() || Boolean(activeBuffer()?.dirty)` 为真时通过 `appKeymap.bind`（`{ scope: "app", when: "always", overFocused: true }`，含 `queueMicrotask` 复绑以避免被 `commandBus.syncKeymap()` 微任务压栈）绑定 `mod+s`，优先调用 `commandBus.execute(COMMAND_IDS.editorSave, "shortcut")` 并在未处理或未触发保存时直接回退 `saveFile(p)`；在 `containerFocused()` 时以 `{ scope: "app", when: "always", overFocused: true }` 绑定 `mod+f` 打开查找栏。**不在 `EditorPanel` 内覆盖/保存/回填 `commandBus` 全局注册**；关闭通过 `EditorJumpTarget` 跳转打开的标签时同步清理对应 `EditorJumpTarget` 并严格按 `jump.nonce` 门控，防止已关闭标签重新打开。
   - *Windows CRLF/LF 保留与 Stale-Write 冲突*：加载文本时记录 `lineSeparator`（`"\r\n"` vs `"\n"`），编辑变更与原子写入前保留原换行符，避免把 CRLF 仓库文件意外改写为 LF；外部并发修改触发 `stale_write_conflict` 时保留对比 Diff、重新加载磁盘版本及强制覆盖保存流程。

### 4. Composer `@files` 串联
1. **RichEditor `mention` 节点纯文本序列化**：修复 `src/components/timeline_utils.ts` 中 `extractInlineText` 对 `node.type === "mention"` 的处理，确保 `@${attrs.id || attrs.label}`（并规范化 `\` -> `/`）在提交 prompt 时完整保留而非被静默丢弃。
2. **Windows `@file` 建议路径规范化**：`src/composer/suggestions.ts` 的 `parseDirectorySuggestionsResponse` 统一把 `\` 转为 `/` 并去除前导 `./`。

---

## 二、Stage 2 本切片改动文件清单（Strictly Owned）

| 层级 | 文件 | 核心改动摘要 |
| :--- | :--- | :--- |
| Rust Daemon | `crates/lyrel-daemon/src/fs_service.rs` | 强化 `resolve_cwd` / `resolve_relative_inside_cwd` Windows `\\?\` 与路径安全边界验证，新增 `--lib fs_service` 单元测试（含 CRLF 保留与 `stale_write_conflict`） |
| Rust Daemon | `crates/lyrel-daemon/src/file_observer.rs` | Windows/macOS `Changes` 精度跳过冗余全树预扫描，规范化 `IgnoreRules::matches` 反斜杠，新增 `--lib file_observer` 单元测试（含 Windows `RecursiveMode::Recursive` 监听与退订屏障） |
| Rust Daemon | `crates/lyrel-daemon/src/directory_suggestions.rs` | 新增 Tier 4 模糊子序列匹配与扩散度排序，强化 `.gitignore` 规则与 Windows `\` -> `/` 规范化，新增 `--lib directory_suggestions` 单元测试 |
| Explorer | `src/explorer/explorer_types.ts`, `explorer_service.ts`, `ExplorerSidebar.tsx`, `ExplorerFixture.tsx` | 接入 `HostApi.subscribeDirectoryWatch` + `subscribeDirectoryChanges` / `HostRuntime.onDirectoryUpdate` 防抖局部刷新，订阅/退订拆分为独立短生命周期 `HostApi` 并做 `disposeSafely` 防重保护（消除卸载时的 `HostApi is disposed` 日志）；删除目录清理缓存；暴露 `onAddToChat`；路径全部 `\` -> `/` 规范化；`computed` 稳定 `showFilesSpinner`/`filesSurfaceMode` 与消息槽位防止后台刷新卸载重构 `<Tree>` 导致失焦 |
| Quick Open | `src/components/command_center_search.ts` | 新增 `searchQuickOpenFiles` / `mergeQuickOpenEntries`（`HostApi.directorySuggestions` + open tabs + MRU 合并，失败自动降级） |
| Code Editor | `src/editor/file_routing.ts`, `src/editor/EditorPanel.tsx`, `src/ui/code/Editor.tsx` | 接入 `EditorJumpTarget`（严格 `nonce` 门控，关闭标签时清理目标防止重开）与 `setEditorDirty`；Preview/Pin 双击固定与替换清理；`line:col` 光标定位；`●` 脏点；`appKeymap` 容器作用域 `mod+s`/`mod+f`（不篡改 `commandBus` 注册）；CRLF/LF 保留；保持 `src/ui/code/index.ts` 导出签名不变 |
| `@files` Linkage | `src/components/timeline_utils.ts`, `src/composer/suggestions.ts` | `extractInlineText` 保留 `mention` 节点 `@path`；`parseDirectorySuggestionsResponse` 规范化 `\` -> `/` |
| 测试 | Rust `#[test]` 与 7 份 TSX 测试文件 | 覆盖 Windows 路径、`line:col` 跳转、Preview/Pin、CRLF/LF、实时树刷新、Quick Open、`@mention` 提取 |

---

## 三、Stage 3 `WorkspaceScreen.tsx` Option-A 集成接线说明（供 Integration 阶段直接落地）

> **注意**：`src/components/WorkspaceScreen.tsx` 与 `src/components/CommandCenter.tsx` 不在 Slice C 文件所有权范围内，Stage 3 集成时按以下契约接线即可（Zero Ambiguity）：

1. **单一共享 `"editor"` DockArea Tab（Option A）**：
   - 将 `openEditorTab(relPath, options?: { line?: number; column?: number; preview?: boolean })` 改为：
     - 调用 `setEditorJumpTarget(ws.workspaceId, { path: relPath, line: options?.line, column: options?.column, preview: options?.preview, nonce: nextNonce() })`；
     - 打开或聚焦 workspace 内唯一共享的 `"editor"` DockArea 标签页（`id: "editor"`, `kind: "editor"`, `title: t("shell.dock.editorTab")`），不再按每个文件创建独立 DockArea tab。
   - 在 `renderDockTab("editor")` 中渲染：
     ```tsx
     <EditorPanel
       testID={`workspace-editor-pane-${tab.id}`}
       hostId={ws.hostId}
       serverId={resolveServerId()}
       cwd={ws.cwd}
       workspaceId={ws.workspaceId}
       hideTabBar={false}
     />
     ```
   - 外层 DockArea `"editor"` 标签页标题旁可通过 `getEditorDirtyPaths(ws.workspaceId).length > 0` 显示全局脏状态提示。
2. **文件链接跳转（Chat / Terminal / Diff -> Editor `line:col`）**：
   - `AgentSessionPane`、`SubagentTimelinePane`、`TerminalPane` 的 `onWorkspaceLinkJump={(link) => openEditorTab(link.path, { line: link.line, column: link.column, preview: true })}`。
   - `ExplorerSidebar`：`onOpenFile={(evt) => openEditorTab(evt.path, { preview: !evt.pinned })}`。
3. **Explorer `onAddToChat` -> Composer `@path` 注入**：
   - 在 `renderSidePanePanel("files")` 中向 `<ExplorerSidebar>` 传入：
     ```tsx
     onAddToChat={({ path }) => {
       // 将 `@${path}` 追加/插入到当前激活的 Composer（activeComposer()），若无则聚焦或打开 draft composer
     }}
     ```
4. **Quick Open (`Ctrl+P`)**：
   - Slice E / Stage 3 可将 `CommandCenter.tsx` 的 `listSearchFiles` 替换为 `searchQuickOpenFiles`（来自 `./command_center_search`），传入当前 `openTabs` 与 `mruFiles` 并在 `onOpenFile` 中调用 `openEditorTab(path, { preview: true })`。
5. **`Ctrl+S` 全局保存回退**：
   - 在 `registerV23ShellShortcuts` 传入 `saveEditor: () => requestActiveEditorSave()`（导出自 `src/editor/EditorPanel.tsx`），保证即使用户焦点不在 `EditorPanel` 内也能保存当前激活编辑器缓冲。

---

## 四、验证输出记录（已实测）

1. **Rust 单元测试（`lyrel-daemon --lib`）**：
   - `cargo test -p lyrel-daemon --lib fs_service` -> `3 passed; 0 failed`（覆盖 Windows `\\?\` 剥离、traversal/反斜杠拒绝、`./` 规范化、CRLF 保留、`stale_write_conflict`）
   - `cargo test -p lyrel-daemon --lib file_observer` -> `3 passed; 0 failed`（覆盖 `IgnoreRules` Windows 反斜杠规范化、`SafetyAuditScheduler`、Windows `RecursiveMode::Recursive` 实时变更与退订屏障）
   - `cargo test -p lyrel-daemon --lib directory_suggestions` -> `2 passed; 0 failed`（覆盖 Windows 反斜杠查询、深层模糊子序列匹配与 `.gitignore` 规则过滤）
2. **TSX / Headless E2E 测试（Windows `1280x800`）**：
   - `nsh test src\explorer\explorer_types.test.ts` -> `4 passed, 0 failed`
   - `nsh test src\explorer\explorer_projection.test.ts` -> `2 passed, 0 failed`
   - `nsh test src\explorer\explorer_projection.test.ts` -> `3 passed, 0 failed`（含 `watchDirectoryTree` 幂等清理与缺失主机安全退订测试）
   - `nsh test src\explorer\explorer_types.test.ts` -> `4 passed, 0 failed`
   - `nsh test src\editor\editor_utils.test.ts` -> `9 passed, 0 failed`（含 CRLF/LF 保留与 `EditorJumpTarget` / `setEditorDirty` Windows 路径规范化）
   - `nsh test src\components\command_center_search.test.ts` -> `6 passed, 0 failed`（含 `directorySuggestions` 深层检索、openTabs + MRU 合并与降级回退）
   - `nsh test src\components\timeline_utils.test.ts` -> `12 passed, 0 failed`（含 `@mention` 节点提取序列化）
   - `nsh test src\composer\suggestions.test.ts` -> `2 passed, 0 failed`（含 `@file` Windows `\` -> `/` 规范化）
   - `nsh test src\explorer\explorer_e2e.test.tsx` -> `5 passed, 0 failed`（含聚焦 `Editor` `mod+s` 落盘清理脏点、实时目录监听自动刷新、右键 `Add to chat` `@path` 注入、关闭 `EditorJumpTarget` 标签不再重开、`EditorPanel` 聚焦/卸载不篡改或复活 `commandBus` 命令回归）
   - `nsh test src\editor\editor_branch_e2e.test.tsx` -> `4 passed, 0 failed`
3. **补充验证与说明**：
   - `nsh check`：Slice C 全部文件零 TS 类型错误；工作区当时并行中的 Slice D 文件 `src/components/TerminalPaneFixture.tsx(432,29)` 存在一处待修类型错误（`Property 'id' does not exist on type 'DockTab'`）。
