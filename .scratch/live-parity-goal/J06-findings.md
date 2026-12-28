# J06 Findings：Lyrel 实机与代码对账问题清单

## 确认需修复的问题

### `J06-F01`（高 · `creatingTab()` 卸载整个 `<DockArea>` 破坏全部面板保活）
- **位置**：`src/components/WorkspaceScreen.tsx:1257-1267`
- **现象**：点击 `[+] -> 新建智能体` 时 `creatingTab.set(true)` 将整个 `<DockArea>` 替换成 `<Spinner />`，导致工作区内所有已打开的终端、编辑器草稿、聊天面板与分屏全部被卸载销毁。
- **修复**：仅在 `loadingAgents() && currentTabs().length === 0` 时展示加载态；已有 Tab 时始终保持 `<DockArea>` 挂载。

### `J06-F02`（高 · `syncDockLayout` 覆盖用户分屏/重排且 `dockLayoutByWorkspace` 切工作区即丢）
- **位置**：`src/components/WorkspaceScreen.tsx:246-279, 323-332, 701`
- **现象**：每次打开/关闭 Tab 或 CLI 实时发现新 Agent 都会调用 `buildSingleGroupLayout` 重置为单组树，抹掉用户拆好的分屏与顺序；且 `dockLayoutByWorkspace` 为组件局部 signal，切换工作区即清空。
- **修复**：将 `dockLayoutByWorkspace` 提升至模块级；新增纯函数 `reconcileDockLayout(existing, tabIds, activeTabId)`，在保留既有分屏/比例/顺序的前提下增量增删 Tab。

### `J06-F03`（中 · 侧栏选中态在间接路由/深链下与主区脱节）
- **位置**：`src/components/AppShell.tsx`
- **修复**：增加路由派生同步 `effect`，当 `currentRoute().kind === "workspace"` 时自动对齐 `selectedWorkspaceKey`。

### `J06-F04`（中 · 外部 CLI 实时发现未过滤 `parentAgentId` 子代理）
- **位置**：`src/components/WorkspaceScreen.tsx:161-170`
- **修复**：在 `filterAgentsForWorkspace` 中排除含非空 `parentAgentId` 的子代理，防止子代理自动弹出顶层 Tab。
