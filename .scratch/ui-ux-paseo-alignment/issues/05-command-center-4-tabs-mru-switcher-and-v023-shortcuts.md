# 05: Command Center 4-Tab、集成 Archived、MRU `Ctrl+Tab` HUD 与全量 `v0.23.0` 快捷键

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 02, 03`

## 目标与背景

将 Command Center 升级为 Paseo 4-Tab 与子列表钻取架构并整合已归档工作区（移除孤立弹窗依赖），新增 MRU 工作区快速切换浮窗（`Ctrl+Tab`），并全量对齐实测 Paseo `v0.23.0` 快捷键矩阵（含 **`Ctrl+J` 新建终端**、**14 项可绑定 Git 动作**与 `?` 帮助弹窗）。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 3.3 节](../paseo-ui-ux-reference.md)
- 对照截图：[14-command-center.png](../screenshots/14-command-center.png)、[15-shortcuts-dialog.png](../screenshots/15-shortcuts-dialog.png)、[21a-settings-shortcuts.png](../screenshots/21a-settings-shortcuts.png)
- 源码锚点：
  - `paseo/packages/app/src/command-center/{command-center.tsx, sections.ts, workspace-file-search.ts, workspace-search.ts}`
  - `paseo/packages/app/src/workspace-switcher/`
  - `paseo/packages/app/src/core-actions/internal/bindings.ts`
  - `paseo/packages/app/src/components/keyboard-shortcuts-dialog.tsx`

## Lyrel 涉及文件与改动设计

1. **`CommandCenter` 4-Tab 与子列表钻取**（`src/components/CommandCenter.tsx`）：
   - 桌面 `640 × 560`（`paddingTop: 48`），顶部搜索框 + 4 个根胶囊 Tab（`全部` / `工作区` / `已归档` / `操作`，支持 `Tab`/`Shift+Tab` 循环）。
   - 子列表钻取（带左箭头返回）：`搜索文件 (Ctrl+P)`、`切换模型`、`切换主题`、插件子列表。
   - 空查询 `全部` 页显示：`最近工作区`（限 3）+ `最近归档`（限 2 + `查看全部已归档`）+ `工作区操作` + `操作`；有查询时显示模糊匹配高亮片段、项目/状态/文件/Provider 图标、匹配的智能体副行与 `#42`/`!42` PR/MR 号搜索。
   - **集成 Archived**：`Ctrl+Y` 与侧栏底栏 `已归档` 图标均直接打开 Command Center 的 `已归档` Tab（支持多 Host 搜索、已归档智能体展开与行内一键 `恢复`）；保留现有 `ArchivedWorkspacesDialog` 供旧路径平滑过渡或重定向。
2. **MRU `WorkspaceSwitcherHud`**（新建 `src/components/WorkspaceSwitcherHud.tsx` + `src/store/workspace_mru_store.ts`）：
   - `Ctrl+Tab` / `Ctrl+Shift+Tab`（Web 为 `Alt+\`` / `Alt+Shift+\``）唤起居中卡片，支持按住切换释放跳转与点按浏览；`52pt` 行含项目图标、标题/分支、Meta 行、相对时间与数字键帽 `1–5`。
3. **全量 `v0.23.0` 快捷键注册表与用户覆盖存储**（`src/actions/commands.ts`、`src/store/shortcuts_store.ts`）：
   - 补齐全部缺失绑定（Windows/Linux 为准，macOS 自动映射 `Cmd`）：`Ctrl+K/P/Y/O/N/L/B/E/./,/T/W`、`Ctrl+Shift+T/P/F/A/B/G/E/Enter/Backspace`、**`Ctrl+J` 新建终端**、`Ctrl+1..9`、`Ctrl+[/]`、`Alt+1..9`、`Alt+Shift+[/]`、`Ctrl+Alt+T`（循环主题）、`Ctrl+Z`（撤销归档，仅 `!editable && !terminal`）、`?`（打开快捷键弹窗）、`Ctrl+/`、`Ctrl+Shift+/`、`Shift+Tab`。
   - 预留 14 项 `Git` 动作命令 ID（默认 `未设置`，由工单 `13` 接入实际执行器）。
   - 支持持久化自定义键位覆盖、多键和弦序列录制、`Backspace` 退格与冲突/拒绝校验。
4. **`KeyboardShortcutsDialog`**（新建 `src/components/KeyboardShortcutsDialog.tsx`）：
   - 基于 `AdaptiveModalSheet`，按域（`通用`/`项目和工作区`/`Git`/`标签和窗格`/`布局`/插件）分组，支持按名称/分区/按键搜索，清除项显示 `未设置`。

## 验收标准

- [ ] Command Center 呈现 `640 × 560` 4-Tab 结构，`Tab`/`Shift+Tab` 循环切换，`Ctrl+P` 进入文件搜索子列表并可返回，`Ctrl+Y` 直达 `已归档` Tab。
- [ ] `Ctrl+Tab` 唤起 MRU Switcher HUD，释放 `Ctrl` 立即跳转，按 `1–5` 直达对应工作区，`Esc` 取消不改变路由。
- [ ] 全量 `v0.23.0` 默认快捷键生效（尤其 `Ctrl+J` 新建终端、`Ctrl+Z` 撤销归档不拦截文本框/终端撤销）。
- [ ] `?` 在非输入框/非终端时弹出可搜索快捷键弹窗，含完整 `Git` 14 项分组。
- [ ] 自定义快捷键冲突检测与持久化经重启保留。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（新增模糊高亮、PR 号搜索、MRU 排序、键位冲突检测单测与交互测试）。
- Windows 11 实机对比 `14`、`15` 截取 Light/Dark 下 Command Center（4 Tab + 子列表）、MRU HUD 与快捷键弹窗。

## Comments

- 已集成 `bf385bab3def79d447d01e7b52a4a0fb141c81da` 的 Command Center/MRU/快捷键实现，并修复 `a542731c9a85613a95efb3d04d2240c249d24365` 的 palette shortcut label 与归档恢复图标类型错误。
- 集成后已运行：`nsh check` 通过；`nsh build` 通过；`nsh test src/components/command_center_search.test.ts src/components/shell.test.tsx --filter 'Ticket 05' --offline` 通过，7/7；`git diff --check` 通过。
- 代理离屏 Windows 宿主测试 1/1 通过，验证双主题 Command Center、Tab、`Ctrl+Y` 与 `?`；仍未完成真实 Windows 实体按键录制/绑定触发、`Ctrl+Z` 输入框/终端保护、MRU 修饰键释放、移动反转列表和窄屏 Web 验收。
- 现有 HostApi 不返回已归档 Agent；PR/MR 搜索仅消费 Forge 缓存；Git 操作执行器留给工单 13。保持 `Status: ready-for-agent`。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
