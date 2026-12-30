# 06: 工作区顶栏、标签栏完整交互与原生 `DockArea` 右侧多标签 Explorer Dock

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 02, 05`

## 目标与背景

将工作区主屏顶栏、标签栏与右侧 **Explorer sidebar** 全面对齐 Paseo `v0.23.0`。利用已核验的 NSH `0.11.0` `<DockArea>` 原生右侧 Dock 能力，将右侧栏从“固定 2 按钮切换单枚举”升级为与主区对等的多标签辅助 Dock，并补齐标签状态指示、完整右键菜单、`Split Down` 与 `WorkspaceScriptsButton` 顶栏下拉。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 4 章](../paseo-ui-ux-reference.md)
- 对照截图：[07b-workspace-new-tab-empty.png](../screenshots/07b-workspace-new-tab-empty.png)、[10a-new-tab-menu.png](../screenshots/10a-new-tab-menu.png)、[10b-workspace-scripts-menu.png](../screenshots/10b-workspace-scripts-menu.png)、[26-workspace-dark-mode.png](../screenshots/26-workspace-dark-mode.png)
- 源码锚点：
  - `paseo/packages/app/src/screens/workspace/{header/, tabs/, workspace-header-menu.tsx, workspace-new-tab-menu.tsx, explorer-sidebar/}`
  - `paseo/packages/app/src/screens/workspace/scripts/{workspace-scripts-button.tsx, workspace-scripts-menu-pages.tsx}`
  - `paseo/packages/app/src/screens/workspace/workspace-tab-menu.ts`

## Lyrel 涉及文件与改动设计

1. **Workspace Header 重构**（`src/components/WorkspaceScreen.tsx`）：
   - 左侧：侧栏折叠 + 标题（项目名副标题，宽屏同名时自动隐藏）+ `工作区操作 (⋯)`（复制路径、复制分支名、导入会话、嵌套 `已归档的智能体 ›`、显示设置）。
   - 右侧：`HostRefusalHeaderButton`（拒绝态时）、插件头按钮插槽（由 `11` 挂载）、**`WorkspaceScriptsButton` 下拉**（运行健康度着色 + 内联 Start/Stop/Restart/查看终端/打开 localhost/复制 URL + 嵌套 Tunnel 选择）、**外部编辑器 Split Button**（本工单先预留目标菜单接口与降级，真实探测由 `12` 接入）、**Git 操作 Split Button**（本工单先支持现有快速提交/更改/PR 导航，15 动作策略由 `13` 接入）、**侧边面板切换**（`Ctrl+E`）。
2. **原生 `DockArea` 右侧多标签 **Explorer sidebar** Dock**（`src/components/WorkspaceScreen.tsx`）：
   - 移除硬编码的 `[文件] [更改] [+]` 单视图状态，改为 NSH `<DockArea>` 原生 right dock，默认挂载 `文件` 与 `更改` 两个 Tab，并支持 `+` 打开差异/终端/PR/智能体/插件辅助面板及与主区双向跨区拖拽（含 `renderDropIndicator` 与 `renderDragPreview`）。
   - 补齐 `Split Down`（垂直分屏）与 `最大化窗格 (Ctrl+Shift+Enter)`；**Focus mode** 下隐藏顶栏/侧栏并在标签栏末尾显示退出按钮。
3. **标签栏（`TabStrip`）与完整右键菜单**（`src/components/WorkspaceTabMenu.tsx`）：
   - 标签宽 `64–160pt`，支持滚轮横向滚动、边界渐隐、`StatusRing`/待查看点、未保存修改圆点、加载骨架、悬停 `×` 与中键关闭、**Agent 富 Tooltip**（完整标题 + 7 位 ID + 最近活动时间）。
   - 右键菜单按类型分流：
     - Agent：复制恢复命令、复制 Agent ID（7 位提示）、重命名、关闭左侧/右侧/其他、重载智能体、移至侧边/主面板、关闭。
     - Terminal：复制 Terminal ID、重命名、批量关闭、移动、关闭。
     - File：Reveal in Files、复制路径、下载、嵌套 `Open With… ›`、批量关闭、移动、关闭。
4. **`+` 新建标签页菜单与空新建标签页**：
   - 由 Daemon 真实目录驱动（去除硬编码 4 Provider 列表）：`智能体 (Ctrl+Shift+A)`、`终端 (Ctrl+J)`、`差异 (Ctrl+Shift+G)`、`浏览器 (Ctrl+Shift+B)`、`Workflows`（Lyrel 一等面板入口）、`重新打开已关闭的标签页 (Ctrl+Shift+T)`、`已归档的智能体 ›`、以及全部 **Terminal profiles** + `编辑配置`。
   - 空工作区默认新建标签页与 `07b-workspace-new-tab-empty.png` 视觉对齐。
   - 维护关闭标签栈以支持 `reopenClosedWorkspaceTab`。

## 验收标准

- [ ] 右侧 **Explorer sidebar** 为真正的 NSH `<DockArea>` 多标签 Dock，默认展示 `文件` 与 `更改`，支持 `+` 新开终端/差异/PR 标签并与主区互拖且不卸载活终端/编辑器状态。
- [ ] 工作区标签展示运行环/待查看点/未保存点，中键可关标签，右键菜单覆盖全部 Agent/Terminal/File 操作。
- [ ] `+` 新建标签页菜单展示准确快捷键（含 `Ctrl+J`）、`Workflows`、重开已关闭标签、已归档智能体与 Terminal profiles。
- [ ] `WorkspaceScriptsButton` 在项目存在 `paseo.json` / `lyrel.json` 脚本时出现于顶栏，可直接启停/看终端/开 URL/配隧道。
- [ ] `Split Down` 与 **Focus mode** 正常工作。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（涵盖标签右键动作、关闭栈重开、Dock 布局持久化与增量合并）。
- Windows 11 实机对比 `07b`、`10a`、`10b`、`26` 检查 Light/Dark 顶栏、下拉菜单、标签状态与右侧多标签 Dock。

## Comments

- 已集成 `836e54af968`：关闭/重开标签抽为工作区级最近关闭栈（上限 12），补充 `Split Down` 并保留现有 `DockArea` 布局持久化与 Focus mode 接线；新增 J06 focused parity tests 与双语文案。
- 集成后已运行：`nsh check` 通过；`nsh test src/components/J06Parity.test.tsx --offline` 通过，4/4；`git diff --check` 通过。
- 已集成 `6b7db534a762`：Workspace Scripts 顶栏控件接入现有 daemon-backed script lifecycle，显示健康指示并提供 Start/Stop/Restart、打开完整 Scripts panel；新增 projection tests。
- 集成后已运行：`nsh check` 通过；`nsh test src/automation/scripts/WorkspaceScriptsButton.test.ts src/automation/scripts/scripts_surface.test.tsx --offline` 通过，8/8；`git diff --check` 通过。
- 已补齐右侧 `DockArea` 的真实多标签挂载：默认仅显示 `Files` 与 `Changes`，其余面板通过 `+` 按需加入；面板注册、标签标题与新增菜单由同一 `SIDE_PANE_TAB_IDS` 列表驱动，并保留 Windows/Linux 标题栏右侧安全间距。
- 当前仍未完成全部 Paseo 侧栏面板（跨区互拖、完整标签右键菜单/状态指示）和 Windows 实机视觉/键盘验收；保持 `Status: ready-for-agent`。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
