# 09: Explorer、Changes/Commits、Diff/Review、文件面板、Terminal 与多 Host Schedules

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 06, 08`

## 目标与背景

将代码工作流与辅助工具面板全面对齐 Paseo `v0.23.0`：Files 树、Changes 树 + Commits、Forge PR/MR 面板、多文件面板体系、Diff 工具栏 + Review 双动作移交、统一浮角 `PaneFind`、Terminal 默认 AI CLI 配置与剪贴板贴图、多 Host `SchedulesScreen`（保留 Lyrel 独有 `ScheduleLogsView`）。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 6 章](../paseo-ui-ux-reference.md)
- 对照截图：[11-workspace-explorer-files.png](../screenshots/11-workspace-explorer-files.png)、[12a-workspace-explorer-changes.png](../screenshots/12a-workspace-explorer-changes.png)、[12-workspace-explorer-changes-diff.png](../screenshots/12-workspace-explorer-changes-diff.png)、[13a-terminal.png](../screenshots/13a-terminal.png)、[17a-schedules.png](../screenshots/17a-schedules.png)
- 源码锚点：
  - `paseo/packages/app/src/file-explorer/`、`components/file-actions-menu.tsx`
  - `paseo/packages/app/src/git/{changed-files-tree.tsx, diff-pane.tsx, commits-section/, pull-request-panel/, workspace-base-branch-picker.tsx}`
  - `paseo/packages/app/src/file-panels/`、`components/zoomable-viewport/`
  - `paseo/packages/app/src/pane-find/`、`review/feedback/`
  - `paseo/packages/app/src/screens/schedules-screen.tsx`、`components/schedules/`

## Lyrel 涉及文件与改动设计

1. **Files 树**（`src/explorer/ExplorerSidebar.tsx`）：
   - 补齐排序下拉（`name | modified | size`）、隐藏文件切换、**树内行内输入新建/重命名**（替代模态框 `EntryNameDialog`）、远程递归搜索扁平结果（含 `Reveal in Files`）、拖拽文件至聊天、分组完整右键菜单（新建/打开/侧边打开/复制路径/相对路径/下载/添加到聊天/重命名/复制/还原/删除；外部编辑器与系统文件管理器项由 `12` 接通）。
2. **Changes 树、Commits 与 Forge PR/MR**：
   - 工具栏内联 `BranchSwitcher` + `WorkspaceBaseBranchPicker`（`branch -> baseRef`）+ PR/MR `#N` 徽章；`DiffModeMenu`（`All`/`Uncommitted`/`Committed`）；单子目录路径压缩与目录级 `+/-`；底部可折叠 **`CommitsSection`**（提交图节点 + 点击看提交差异）。
   - `ChangeRequestPanel.tsx`：新增真 SVG **`ChecksRing`** 进度环、按状态分桶检查列表（含 **“将日志添加到聊天”**）、时间线（含 **“将评论/评审/全部添加到聊天”**）。
3. **文件面板体系、Editor 与预览**（`src/editor/EditorPanel.tsx`、`src/editor/file_routing.ts`）：
   - 新增 **`builtin:html`** 沙箱 CSP Preview ↔ Source；**`ZoomableImage`** 可平移缩放图片预览 + 浮层缩放工具条；Markdown 预览补齐 **YAML Front-Matter 表格**与工作区相对链接解析。
   - 新增 **`FilePanelPicker`** 首次选择弹层、标签菜单 **`Open With…`** 与 `Settings → 文件` 扩展名关联表。
   - **遵守 `ADR-0006`**：保留显式 **`Ctrl+S`** 保存 + 3 动作冲突横幅（不改 800ms 自动保存）；NSH `<Editor>` 无内置 Vim 模式，不造假 Vim。
4. **Diff 查看器、Review 双动作移交与统一 `PaneFind`**：
   - 直连 NSH `<DiffView>` 原生 props：`ignoreWhitespace`（隐藏空白差异）、`softWrap`（自动换行长行）、`expandAll`（折叠/展开全部文件）与右键菜单（复制选区/复制行/全选）。
   - **遵守 `ADR-0006`**：悬浮 **`Send N comments`** + 目标 Agent 选择器，默认动作 **“注入草稿（不自动发送）”**，并显式提供 **“直接发送”** 按钮。
   - 统一浮角 **`PaneFind`**（`340px`，重叠高亮时自动上下翻转角落），共享给 Editor（含 Replace）、Terminal 与 Chat。
5. **Terminal 与 Schedules**：
   - **遵守 `ADR-0006`**：默认内置 **Terminal profiles** 改为 4 个 AI CLI 模板（`Claude Code`、`Codex`、`OpenCode`、`Pi`），新建普通终端仍启动 OS 默认 Shell；新增 `scrollbackLines`（默认 `10000`）配置与剪贴板贴图支持（远端拖拽上传由 `16` 补齐）。
   - `SchedulesPage.tsx` / `ScheduleForm.tsx`：升级为多 Host 聚合、`HostFilter`、`Active`/`Ended` 分段、可视化 `CadenceEditor`、`CombinedModelSelector` 与 `local|worktree` 隔离；**保留 `ScheduleLogsView`**，收编到每行 kebab `查看运行日志` → `AdaptiveModalSheet`。

## 验收标准

- [ ] Files 树支持排序、隐藏文件、行内新建/重命名与拖入聊天；Changes 树显示目录压缩、目录 `+/-`、`DiffModeMenu` 与 `CommitsSection`。
- [ ] Diff 工具栏隐藏空白、自动换行、折叠全部均实时作用于 NSH `<DiffView>`；Review 悬浮按钮支持选目标 Agent 并提供“注入草稿（默认）”与“直接发送”。
- [ ] `.html` 可在 Preview/Source 间安全切换，图片支持缩放平移，Markdown 显示 YAML front-matter 表。
- [ ] Editor、Terminal、Chat 共用同一自动避让角标 `PaneFind`。
- [ ] Schedules 支持多 Host 聚合与可视化 `CadenceEditor`，行 kebab 可打开 `ScheduleLogsView` Sheet。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（涵盖路径压缩、Diff 模式切换、YAML front-matter 解析、Review 双动作移交、PaneFind 自动翻转）。
- Windows 11 实机对比 `11`、`12a`、`12`、`13a`、`17a` 截取 Light/Dark 全部工作流表面。

## Comments

- 已集成 `4c5ec2372a4c` 与 `44717536f744`，并修复集成后 `9d67cb2ea4` 的 nullable Host/review selector 类型：Explorer name/modified/size 排序、隐藏文件和 workspace 偏好；Diff ignoreWhitespace/softWrap/expandAll、review target 与草稿注入/直接发送 seam；Schedules Host selector 与 cron/every_ms/once cadence projection。
- 集成后已运行：`nsh check` 通过；`nsh test src/explorer/explorer_projection.test.ts src/diff/diff_projection.test.ts src/automation/schedules/schedules_surface.test.tsx src/store/code_workflow_store.test.ts --offline` 通过，22/22；`git diff --check` 通过。
- 未实现后端 schedule 聚合/RPC、PaneFind 全面接入、HTML/image/Markdown panel parity、拖入聊天、Forge/Commits/PR 后端和 Windows Light/Dark 实机视觉；保持 `Status: ready-for-agent`。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
