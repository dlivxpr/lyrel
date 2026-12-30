# 03: 侧边栏全功能对齐（分组、排序、显示偏好、行状态、标签与底栏）

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 02`

## 目标与背景

在保留 NSH 虚拟化 `<List>` 前提下，将桌面侧边栏全面对齐 Paseo `v0.23.0`：补齐 Pinned 分区、3 分组 × 5 排序与手动拖拽、完整显示偏好钻取子菜单、**Workspace label** 管理弹窗、富工作区行/悬停卡/一键归档/内联重命名/批量多选、项目组头右键菜单、响应式底栏溢出菜单、`HostPicker` 与 `HelpMenu`。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 3.1 节](../paseo-ui-ux-reference.md)
- 对照截图：[04-empty-shell-new-workspace.png](../screenshots/04-empty-shell-new-workspace.png)、[07-sidebar-display-prefs.png](../screenshots/07-sidebar-display-prefs.png)、[26-workspace-dark-mode.png](../screenshots/26-workspace-dark-mode.png)
- 源码锚点：
  - `paseo/packages/app/src/components/left-sidebar.tsx`
  - `paseo/packages/app/src/components/sidebar/{workspaces/, display-preferences/, empty-states.tsx, phone/, workspace-meta-row/}`
  - `paseo/packages/app/src/workspace-labels/`
  - `paseo/packages/app/src/sidebar-selection/`

## Lyrel 涉及文件与改动设计

1. **侧栏状态与视图模型**（`src/store/shell_store.ts`、`src/store/sidebar_view_store.ts`）：
   - 支持 **Pinned** 置顶集合（上限 20 + `Show more`）、**分组**（`project` / `status` / `none`）、**排序**（`manual` / `created` / `lastPrompt` / `status` / `statusChange`）、**标题源**（`title` / `branch`）、**显示开关**（8 项 Meta 行 + CI 样式 `iconAndText|icon|none` + 尾随 `diff|timestamp` + 插件徽章开关）、**筛选**（Host / Project / **Workspace label** / `showBackground`）。
   - 每组默认最多 7 行，非 `done` 状态例外全显；折叠组下当前激活 **Workspace** 仍透出。
2. **显示偏好钻取菜单**（`src/components/SidebarDisplayPreferences.tsx`，宽 `232pt`）：
   - 支持子页钻取（`显示`、`Checks`、`主机筛选`、`项目筛选`、`标签筛选` + `管理标签`）。
3. **项目组头与工作区行**（`src/components/Sidebar.tsx`、`src/components/WorkspaceMetaRow.tsx`、`src/components/WorkspaceHoverCard.tsx`）：
   - 项目组头（`30pt` 指针 / `44pt` 触控）：确定性 10 色身份色首字母/自定义图标、悬停 `+` 新建工作区、折叠箭头、右键菜单（项目设置、在文件管理器打开 [待 `12` 接入能力门控]、新窗口打开、编辑项目、移除项目）。
   - 工作区行：前置状态圆点/`StatusRing`/`StatusWaitingRing`/选择框、标题（桌面 `>= 992pt` 支持**内联重命名**，窄窗回退弹窗）、快捷键角标 `1–9`、悬停 `TrailingActionScrim` 渐隐遮罩下的**一键归档**与 `⋮` 菜单、`WorkspaceMetaRow`（分支、项目、扁平 Host 徽标、可点 PR/MR 号、CI 指示、运行服务摘要、`WorkspaceLabelChip`、插件行徽章）与桌面 `WorkspaceHoverCard`。
   - 完整工作区右键/`⋮` 菜单：复制路径、复制分支名、重命名、标记已读/未读、置顶/取消置顶、**标签**子菜单、多选（进入批量模式并在底部浮出 `WorkspaceSelectionToast`：数量 + 批量归档 + `Esc` 退出）、归档。
4. **Workspace label 管理弹窗**（新建 `src/components/WorkspaceLabelManagerModal.tsx`）：
   - 基于 `AdaptiveModalSheet`，支持搜索、多 Host 筛选、列表→编辑色板（10 色 `identity-colors`）与删除确认（展示受影响工作区数量）。
5. **空态与底栏**（`src/components/Sidebar.tsx`、`src/components/SidebarFooter.tsx`）：
   - 无项目空态：两张与工作区行同宽高的动作卡（`添加项目` + `导入会话`）；筛选无结果：清除筛选动作行。
   - 底栏图标条：`添加项目`、`主机`、`计划`、`已归档`、`插件` | `帮助与支持`、宽度不足时自动收入 `SidebarFooterOverflowMenu`、`设置`。
   - `HostPicker`（`minWidth: 328`）：搜索、在线状态、RTT 延迟、`添加主机`、`管理主机`。
   - `HelpMenu`（`width: 280`）：键盘快捷键、`更新日志`、`诊断`、Discord/GitHub 链接、App + 各 Host Daemon 版本号。
   - 保留 `DESIGN.md` Motion Inventory 登记与中英双语 i18n。

## 验收标准

- [ ] Pinned 分区、`project`/`status`/`none` 分组、5 种排序及 `manual` 拖拽重排（项目组与工作区行）均可持久化且在虚拟化 `<List>` 下流畅运行。
- [ ] 显示偏好菜单可钻取切换全部 8 项 Meta 行与 4 类筛选，筛选无结果出现一键清除行。
- [ ] 工作区行悬停展示 `TrailingActionScrim` + 一键归档 + `⋮`；批量多选模式弹出 `WorkspaceSelectionToast` 并支持 `Esc` 退出。
- [ ] `>= 992pt` 下可内联重命名工作区，`WorkspaceHoverCard` 在拖拽/重命名/右键菜单/多选期间自动抑制。
- [ ] 缩窄侧栏至 `200pt` 时，底栏图标按优先级自动折叠进溢出菜单，无裁切或重叠。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（新增分组/排序/截断/筛选纯函数单测与交互测试）。
- Windows 11 实机对比 `04`、`07`、`26` 检查 Light/Dark 侧栏空态、分组、显示偏好弹窗、MetaRow、HoverCard 与底栏溢出。

## Comments

- 已在 `a24fc26eb021` 集成：Pinned（上限 20 / Show more）、project/status/none 分组、manual/created/lastPrompt/status/statusChange 五种排序、manual order、Host/Project/label/background 筛选、标题源、7 行分组截断、跨 Host 选择键、重命名/置顶/标签/批量选择/归档入口、Workspace label manager 和中英双语文案。
- 集成后修复 NSH 类型问题：移除不支持的 JSX `key`/按钮变体/图标，改用现有 `Button` 与 `Icon` API；标签删除确认显示受影响工作区数量。
- 已运行（集成分支最后一次编辑后）：`nsh check` 通过；`nsh build` 通过；`nsh test src/store/sidebar_view_store.test.ts src/store/shell_store.test.ts src/components/J02Parity.test.tsx --offline` 通过，15/15；`git diff --check` 通过。
- HostApi 在 `.nsh/types/lyrel-native.d.ts` 中是 borrowed capability，未暴露 `dispose()`/`Symbol.dispose`，未猜测添加释放调用。
- 尚未完成 `nsh run` Windows 实窗视觉对账、Light/Dark 截图、hover/拖拽/窄栏溢出与完整无障碍键盘证据；保持 `Status: ready-for-agent`，不可签收为 resolved。

- 已集成 `0bf8630574bc`：显示偏好逐级钻取接线，标题来源、8 个元数据开关、CI 样式、尾部时间／变更行数和插件徽章接入工作区行；缺少 daemon 数据时保持隐藏；新增 11 项 focused coverage。
- 集成后 `nsh check` 通过，`git diff --check` 通过；定向 store/UI 测试共 21 项，其中 20 项通过，1 项既有桌面 shell 测试因隔离环境停留 Welcome 页、未出现 `id:sidebar-panel` 而失败，未将其伪报为通过。
- 仍未完成 Windows 实窗 Light/Dark/Reduced Motion、手动拖拽、hover card、内联重命名、项目组菜单、底栏溢出、Host RTT 和完整 HelpMenu；保持 `Status: ready-for-agent`，不可签收为 resolved。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
