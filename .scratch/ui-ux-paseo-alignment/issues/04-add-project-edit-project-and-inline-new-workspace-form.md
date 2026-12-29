# 04: Add Project 3-Tab 键盘流、Edit Project Sheet 与 New Workspace 内联表单

- `Status: ready-for-agent`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 03`

## 目标与背景

完善项目管理入口与新建工作区表单：把 `AddProjectDialog` 打磨至 Paseo `v0.23.0` 固定高度与完整键盘交互（并补齐中文翻译），新增 `ProjectEditSheet`，并将 `NewWorkspaceScreen` 升级为内联 **Isolation** / Existing Worktree / Base Ref / Terminal Profile 与复用 `RichComposer` 的完整表单。（GitHub 仓库实时搜索与自定义图片上传后端由 Wave 3 工单 `16` 补齐。）

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 3.2 节](../paseo-ui-ux-reference.md)
- 对照截图：[05-add-project-dialog.png](../screenshots/05-add-project-dialog.png)、[06-new-workspace-isolation.png](../screenshots/06-new-workspace-isolation.png)、[06b-new-workspace-isolation-menu.png](../screenshots/06b-new-workspace-isolation-menu.png)
- 源码锚点：
  - `paseo/packages/app/src/add-project-flow/{index.tsx, model.ts}`
  - `paseo/packages/app/src/components/project-edit-sheet.tsx`
  - `paseo/packages/app/src/screens/new-workspace/form/{index.tsx, options.tsx, launch-control.tsx, ref-picker-toolbar.tsx}`

## Lyrel 涉及文件与改动设计

1. **`AddProjectDialog`**（`src/composer/ProjectWorkspaceDialogs.tsx`）：
   - 桌面高度固定 `560pt`（切 Tab 零抖动），顶部多 Host `HostPill`（离线保草稿与提示横幅）。
   - 3-Tab `SegmentedControl`（`Existing` / `Clone` / `New folder`）绑定 `Ctrl+1/2/3` / `Cmd+1/2/3` 切换。
   - 支持 `↑`/`↓` 选中搜索结果、`Enter` 提交、底部快捷键提示条，记住每 Host 默认父目录（`LocationField`）。
   - **修正 Paseo `v0.23.0` 中文漏翻**：`locales/zh-CN.yml` 与 `locales/en.yml` 全部本地化。
2. **`ProjectEditSheet`**（新建 `src/components/ProjectEditSheet.tsx`）：
   - 基于 `AdaptiveModalSheet`（`maxWidth: 440`），支持重命名项目与选择 10 色默认首字母图标（自定义图片上传/URL 预留入口对接 `16`）。
3. **`NewWorkspaceScreen` 内联表单升级**（`src/components/NewWorkspaceScreen.tsx`）：
   - 直接内联展示：
     - **Project** 选择器（含 `No project` 与底部 `Add project`）
     - **Host** 选择器（在线状态点 + `Add host`）
     - **Isolation** 选择器（`项目目录` / `新建 worktree` / `已有 worktree` [仅存在外部 worktree 时出现]）
     - **Base Ref** 工具栏（分支与 PR/MR 列表、`Branch off` vs `Check out` 切换、分支已在其它 worktree 检出警告）
     - **Launch** 选择器（智能体聊天 vs 终端配置列表）
     - `导入会话` 按钮（直接打开 `ImportSessionSheet`）
     - 预留 `pluginNewWorkspaceItems` 插槽（由 `11` 挂载）
   - 将主输入区从普通 `<Textarea>` 迁移为复用 **`RichComposer`**（完整支持 `@files`、`/commands`、`/skills`、附件托盘与内联听写）。
   - **允许聊天模式空提示词直接创建空工作区**。

## 验收标准

- [ ] `AddProjectDialog` 在 `Existing`/`Clone`/`New folder` 三个 Tab 切换时高度固定为 `560pt`，支持 `Ctrl+1–3` 与 `↑↓/Enter` 键盘全流程，中文界面无残留英文。
- [ ] `ProjectEditSheet` 可重命名项目并在侧栏实时同步。
- [ ] `NewWorkspaceScreen` 可一步内联选择 `项目目录`/`新建 worktree`/`已有 worktree` 与基线分支，带首条富文本/附件消息或空消息均可成功创建并跳转。
- [ ] `NewWorkspaceScreen` 中点击“导入会话”打开独立 `ImportSessionSheet` 而非 Command Center。
- [ ] 多 Host 下切换 Host 时草稿不丢失，离线 Host 明确禁用提交并显示原因。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机对比 `05`、`06`、`06b` 截取 Light/Dark 状态下的弹窗与下拉菜单。
