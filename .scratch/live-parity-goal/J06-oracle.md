# J06 Oracle：Workspace 多面板与 DockArea（拆分、重排、Zoom、切 Tab 保活、侧栏联动、外部 CLI 实时发现）

## Paseo 基线（`paseo/` 源码）
- **多面板拆分/重排/Zoom**：`workspace-layout-store.ts` 与 `split-layout.tsx:35-84` 保留已有分屏与比例，新增/发现 Tab 时增量并入现有树，绝不覆盖用户分屏。
- **切 Tab 保活**：`RetainedPanel`（`retained-panel.tsx:45-75`）保持非活跃面板挂载；新增 Tab 不会卸载已有面板。
- **侧栏联动**：`resolveSidebarSelectedWorkspace` 由当前路由直接派生，不随间接导航漂移。
- **外部 CLI 实时发现**：`agent_update` 推送至打开的工作区，过滤 `background`/`archivedAt`/`parentAgentId` 子代理后增量合并到 Tab 树。
