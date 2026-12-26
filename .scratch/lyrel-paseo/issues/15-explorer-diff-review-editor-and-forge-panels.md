# 目录关联面板与工作区面板（Explorer sidebar、DiffView 代码评审、Editor 与 Forge PR/MR 面板）

Type: grilling
Status: resolved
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

## Answer

本单（Q1–Q6）已全部确认定稿，已在 [DESIGN.md](../../../DESIGN.md) 登记 Explorer / Diff / Editor / Forge 面板的 Motion Inventory，并锁定双键控隔离表、NSH 原语配置与端到端评审闭环规范。

### 1. Store 双键控隔离校验表

| 状态 / 数据域 | 强制键控 | 归属语义 | 共享 `cwd` 双工作区行为 |
| --- | --- | --- | --- |
| Git status、Git diff 流、**Change request** 状态与 timeline、文件预览内容、目录列表 | `(serverId, cwd)` | **Directory-backed surface** | 完全共享同一真相与底层订阅，绝不分叉 |
| Review 草稿评论、工作区 diff 比较基准 override、**Composer** 附件与草稿、**Explorer sidebar** 展开路径与选定节点、**Tab** 列表 | `workspaceId` | **Workspace-owned state** | 严格隔离，绝不向同目录兄弟工作区泄漏 |

### 2. `Explorer sidebar`（Files & Changes 双树）

- 基于 NSH `0.11.0` `Tree`（虚拟化、键盘方向键/Home/End/typeahead、无障碍层级播报）渲染：
  - **Files 树**：集成 `src/ui/FileIcon`（构建期预处理 Material 图标）、顶部搜索过滤、`onItemPress` 预览 / `onAction` 固定打开、`ContextMenu` 新建/重命名/复制/删除与 `256 KiB` 二进制流上传/下载；
  - **Changes 树**：分组展示暂存/未暂存/未跟踪文件，提供行内一键 stage/unstage/discard（含危险确认 `AlertDialog`）。
- 路由偏好：Desktop 停靠左 Dock（可拖出为 **Side pane**），Mobile 位于三栏右侧并通过 **Sheet tab** 瞬时打开文件或 Diff。

### 3. `DiffView` 行内评审草稿（Review Drafts）与边界降级

- 全面复用 NSH `DiffView`：消费二进制 `diff` 帧投影或 patch；Desktop 默认 `split` 可切 `unified`，Mobile 默认 `unified` + `selectLineOnPress`。
- 利用 `annotations`/`renderAnnotation`/`renderAddAnnotation` 挂载行内评审草稿、`hunkBounds` 驱动 overview ruler、`revertHunk`/`acceptHunk` 快捷操作。
- Review 草稿评论持久化于 `workspaceId` 下，支持增删改、按文件计数与「**一键打包为 Attachment 注入 Composer 交由 Agent 修复**」。
- 对 `diffTooLarge` / `omitted` 与二进制文件降级为元信息卡 + 手动按文件按需展开，不阻塞主渲染线程。

### 4. `Editor` 多标签编辑、外部磁盘冲突与非文本预览分流

- 代码与文本编辑直接使用 NSH `Editor`（语法高亮、代码折叠、查找替换、软换行、未保存脏态指示、只读/可编辑切换、⌘S/Ctrl+S 写回 `fs.file.write`）。
- 订阅 `fs.file.update` 实时感知磁盘外部变更：无本地未保存改动时静默刷新；存在未保存编辑时展示顶部冲突横幅（**Stale-write conflict** 语义：Diff 对比 / 重载磁盘 / 覆盖保存）。
- 按 MIME/扩展名分流：Markdown 支持 `TextView` 预览与 `Editor` 源码切换；图片走 `Image` 预览；PDF/二进制文件提供下载或桌面 `openPath`/`revealPath` 外部打开。

### 5. Git 操作、`BranchSwitcher` 与合并冲突指引

- 整合 `BranchSwitcher`（`Combobox`/`Select` 搜索切换与创建分支，调用 `validate_branch_request` 实时校验）、Commit/Push/Pull/Fetch/Stash 及一键触发 Daemon 内部 Agent 生成提交信息（`metadataGeneration.commitMessage`）。
- 出现 **Git merge conflict** 时在 Changes 树置顶高亮冲突文件，并在 `Editor`/`DiffView` 提供冲突区块定位与「交由 Agent 解决」快捷入口。

### 6. 多 Forge `Change request`（PR/MR）面板与归档恢复

- 按宿主 **Forge** manifest 自动切换名词与编号前缀（GitHub/Gitea/Forgejo/Codeberg 显示 **PR** `#123`，GitLab 显示 **MR** `!123`）。
- 展示 CR 摘要、CI checks（含 `traits`: `manual`/`action_required`/`warning` 与 `get_check_details`）、评审对话时间线、关联 Diff 跳转、Approve / Merge / Auto-merge（`checkout.forge.set_auto_merge`），以及一键从 PR/MR **Branch off / Check out** 新建 **Worktree**。
- 提供 `archived-workspaces` 归档列表检索、撤回归档（`workspace.archive.undo`）与 `workspace.recovery.inspect`/`restore`（恢复 `refs/lyrel/kept-commits/` 保留提交）。

### 7. 端到端评审闭环测试计划（`nsh test`）

1. **双键控隔离测试**：同目录建立两个 `Workspace`，验证 Git status/diff 更新同步可见，而 Review 草稿评论与展开树路径彼此零泄漏。
2. **评审闭环与冲突测试**：`Tree` 键盘导航打开变更 → `DiffView` 新增行内 Review 评论 → 一键注入 **Composer** → `Editor` 编辑触发外部磁盘修改弹出冲突栏 → **Forge** PR/MR 名词切换与归档恢复验证。
