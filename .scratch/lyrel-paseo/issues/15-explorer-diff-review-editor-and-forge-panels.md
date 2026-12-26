# 目录关联面板与工作区面板（Explorer sidebar、DiffView 代码评审、Editor 与 Forge PR/MR 面板）

Type: grilling
Status: open
Blocked by: 09, 12

## Question

如何严格执行 **Directory-backed surface** 与 **Workspace-owned state** 的双键控隔离，并基于 NSH `0.11.0` 的 `Tree`、`DiffView`、`Editor` 构建完整的 **Explorer sidebar**、代码差异与行内评审、多标签文件编辑、Git 操作与 **Forge** **Change request**（PR/MR）工作区面板？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/app/src/{file-explorer/,file-pane/,file-panels/,git/,review/,archived-workspaces/}`、`paseo/packages/app/src/components/{file-pane.tsx,diff-pane.tsx,branch-switcher.tsx}`、`paseo/packages/app/src/hooks/use-file-explorer-actions.ts`，以及 `paseo/docs/{architecture.md,explorer-sidebar.md,file-icons.md,forge-providers.md}`。
- **前置依赖**：[项目注册表、Workspace/Worktree 生命周期、文件观察器与多 Forge（PR/MR）架构](./09-projects-workspaces-git-and-forges.md)、[跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）](./12-prototype-cross-platform-shell-and-dock-layout.md)。

### 本单待决定的核心架构/设计问题

1. **双键控缓存纪律强制落地**：将 Git status、Git diff、**Change request** 状态/timeline、文件预览内容与目录列表严格键控在 `(serverId, cwd)`（**Directory-backed surface**）；将 Review 草稿评论、工作区 diff 比较模式 override、**Composer** 附件以及 **Explorer sidebar** 展开/导航状态严格键控在 `workspaceId`（**Workspace-owned state**）。禁止相互混用。
2. **Explorer sidebar（Files & Changes 双树）**：基于 NSH `Tree` 渲染项目文件树（集成 Material 文件图标、过滤、新建/重命名/删除、上传/下载 256 KiB 二进制流）与 Changes 变更树（暂存/未暂存/未跟踪、一键 stage/unstage/discard）；定义在 Desktop 停靠栏、**Side pane** 与 Mobile **Sheet tab** 间的路由偏好。
3. **`DiffView` 与行内代码评审（Review Drafts）**：核实 NSH `0.11.0` `DiffView` 的 `split`/`unified`、`wordAlt`/`char` 行内高亮、Hunk 折叠展开与 `annotations`/`decorations` 能力；设计行内评审草稿评论（增删改、持久化在 `workspaceId` 下、一键打包为 **Attachment** 注入 **Composer** 交由 Agent 修复）以及大文件/二进制差异降级显示。
4. **`Editor` 文件预览与多标签编辑**：基于 NSH `Editor` 构建语法高亮、查找替换、只读/可编辑切换、未保存脏态指示、外部磁盘变更冲突提示（**Stale-write conflict** 比较与重加载）以及 Markdown/图片/PDF 预览分流（复用 `TextView` / `Image`）。
5. **Git 操作与 `BranchSwitcher`**：设计分支切换、创建分支、暂存/提交（含 AI 生成提交信息使用 internal agent 能力）、push/pull/fetch 以及 **Git merge conflict** 展示与解决指引。
6. **Forge **Change request**（PR/MR）面板**：根据宿主 **Forge** 正确渲染名词（GitHub/Gitea/Forgejo 用 **PR**，GitLab 用 **MR**），覆盖 CI checks 状态、评审对话时间线、关联 Diff 跳转、approve/merge/auto-merge 操作、从 PR/MR **Branch off / Check out** 新建 **Worktree** 以及已归档工作区列表与恢复（`archived-workspaces`）。

### 约束与交付出口

- **约束**：必须复用 NSH `Tree`、`DiffView`、`Editor`、`TextView`；严禁让两个共享 `cwd` 的工作区在 Git 状态上分叉或泄漏彼此的 Review 草稿；每个列表与树须支持键盘方向键导航与无障碍角色。
- **交付出口**：产出 Store key 隔离校验表、Explorer/Diff/Editor/Forge 面板状态机与 NSH 控件配置方案、大文件/二进制边界处理规则以及端到端评审闭环测试计划。
