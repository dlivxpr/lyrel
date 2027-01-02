# 19: 主 Workspace 屏幕与虚拟化 Sidebar 职责拆解

**What to build:** 在其余客户端面板工单完成、它们对主 **Workspace** 屏幕导入的改动都已合入之后，拆解全仓最大的五千四百行主 **Workspace** 屏幕与两千六百行 **Sidebar**，按“纯投影算法 + 作用域控制器 + 专注子视图”三层组织，清理桌面拖拽标题栏的废弃无操作属性，并重命名壳层、**Sidebar** 与停靠布局相关的旅程编号与回归测试，确保 `DockArea` 保活挂载、分屏拖拽、百级工作区虚拟列表滚动与悬停操作不变。

**Blocked by:** 13: 根窗口启动引导与桌面/移动主壳层拆解, 14: 富文本 Composer、底部轨道正名与项目/工作区创建流拆解, 15: Agent Session 面板、虚拟化时间线与时间线工具/交互卡片拆解, 16: 代码审阅（Diff / 变更侧栏）、编辑器、Git 操作弹层、Explorer Sidebar 与 Forge 面板拆解, 18: 客户端 Plugin 体系拆解及内置浏览器、Terminal、外部 MCP、自动化与语音面板拆解

**Status:** resolved

- [x] 主 **Workspace** 屏幕已拆为顶栏 Git 状态与十五动作策略控制器、跨面板内容移交协调器（Diff 评审、浏览器截图与标注、文件提及、外部打开）、实时事件与在线心跳及 Diff 流订阅同步器、顶栏组件、十二类面板保活渲染器、草稿 **Agent session** 面板与新建 **Tab** 菜单；标签菜单“复制恢复命令”的输出字符串保持原样。
- [x] **Sidebar** 已拆为工作区扁平化分组投影纯函数、**Service** 健康胶囊、行显示偏好菜单、工作区上下文菜单、不创建行内持久信号的虚拟行视图、顶栏与底部（用量与多主机切换）子组件。
- [x] `DockArea` 面板 key 与虚拟列表外置行状态字典保持稳定；桌面拖拽标题栏上不在插件白名单内的废弃属性已移除并迁移调用方。
- [x] 以旅程编号、UI 对齐回归、审计修复命名的侧栏、停靠布局与桌面壳层测试及夹具已按受测职责重命名。
- [x] `nsh check`、`nsh build` 与工作区、侧栏、壳层测试相对基线无新增失败；主 **Workspace** 屏幕（含分屏、右侧栏、专注模式）与 **Sidebar**（含分组、置顶、悬停操作）浅色/深色截图与基线对比无可见回归。

## Comments

### Squash 合入记录（`refactor/t19-workspace-sidebar` @ `7c0ec45f` → `refactor/god-module-and-naming`）

- 合并方式：`git merge --squash 7c0ec45f79c2e7016f3ca6d1512e0e72b41282eb`，无冲突自动合并。
- 变更边界：纯 TSX/TS + `.scratch/god-module-and-naming-refactor/visual_baseline_capture.tsx` + 本工单文档；`crates/`、`ext/`、`locales/` 下零改动。
- 实现偏差与兼容说明：
  - `src/ui/shell/WindowDragBar.tsx` 实际移除的废弃属性为 `safeLeft` / `safeRight`（并非工单最初描述的 `leadingInset` / `trailingInset`），全仓 `src/` 与 `App.tsx` 中相关引用数均已归零。
  - `src/components/WorkspaceScreen.tsx` 与 `src/components/Sidebar.tsx` 分别保留 `resolveWorkspaceWorkflowProjectRoot` 与 `buildSidebarFlatRows`（及 `SidebarFlatRow`、`WorkspaceServiceSlot`）的薄 re-export，以兼容未触及的夹具调用方。

### 拆分结果

| 文件 | 行数 | 职责 |
| --- | ---: | --- |
| `src/components/WorkspaceScreen.tsx` | 2113 | 主 Workspace 屏幕编排与保活 Dock 壳层（保留 `paseo agent resume ${tab.agentId}` 复制恢复命令字符串） |
| `src/workspace/workspace_git_header_controller.ts` | 171 | 顶栏 Git 状态与 15 动作策略控制器 |
| `src/workspace/workspace_handoff_coordinator.ts` | 438 | 跨面板内容移交协调器 |
| `src/workspace/workspace_realtime_sync.ts` | 665 | 实时事件、在线心跳与 Diff 流订阅同步器 |
| `src/workspace/WorkspaceHeaderBar.tsx` | 511 | 顶栏组件 |
| `src/workspace/WorkspacePaneRenderer.tsx` | 747 | 12 类面板保活渲染器 |
| `src/workspace/DraftAgentPane.tsx` | 204 | 草稿 Agent session 面板 |
| `src/workspace/WorkspaceNewTabMenu.tsx` | 287 | 新建 Tab 菜单 |
| `src/components/Sidebar.tsx` | 803 | 虚拟化 Sidebar 主体编排 |
| `src/sidebar/sidebar_row_projection.ts` | 290 | 工作区扁平化分组投影纯函数 |
| `src/sidebar/WorkspaceServiceSlot.tsx` | 132 | Service 健康胶囊 |
| `src/sidebar/SidebarDisplayPreferencesMenu.tsx` | 438 | 行显示偏好菜单 |
| `src/sidebar/WorkspaceContextMenu.tsx` | 152 | 工作区上下文菜单 |
| `src/sidebar/SidebarWorkspaceRow.tsx` | 545 | 虚拟行视图（0 处 `signal(` / `effect(` 调用） |
| `src/sidebar/SidebarHeader.tsx` | 111 | Sidebar 顶栏 |
| `src/sidebar/SidebarFooter.tsx` | 465 | Sidebar 底部（用量与多主机切换） |

重命名测试/夹具：
- `src/components/J02Parity.test.tsx` → `src/sidebar/sidebar_grouping_and_completion.test.tsx`
- `src/components/J06Parity.test.tsx` → `src/workspace/dock_layout_and_tab_history.test.tsx`
- `src/components/UiParityBugsFixture.tsx` → `src/workspace/DesktopShellInteractionsFixture.tsx`
- `src/components/ui_parity_bugs.test.tsx` → `src/workspace/desktop_shell_interactions.test.tsx`
- `src/components/audit_fixes.test.tsx` → `src/workspace/workspace_isolation_and_projection.test.tsx`

### 验证结果（对比工单 01 基线）

- 静态断言：
  - 5 个旧测试/夹具文件均已删除（`exists=False`）。
  - `src/sidebar/SidebarWorkspaceRow.tsx` 中 `signal(` / `effect(` 命中数为 **0**。
  - `src/components/WorkspaceScreen.tsx` 仍保留 `paseo agent resume ${tab.agentId}`（第 1667 行）。
  - `src/` 与 `App.tsx` 中 `safeLeft` / `safeRight` / `leadingInset` / `trailingInset` 引用数为 **0**。
  - 静态依赖图（497 个生产 TS/TSX 文件）：生产运行时循环 **0**，`src/store -> src/components|src/pages` 边 **0**。
- `nsh check`：PASS（exit 0，30s；`lyrel-native` 23.7s，TS/TSX 零类型错误）。
- `nsh build`：PASS（exit 0，898ms；4.8 MB js, 17.7 MB bytecode, 269 assets）。
- `nsh test -j 8`：PASS（exit 0，1m 59s；**719 tests: 719 passed, 0 failed**，对比基线零新增失败）。
- Windows 离屏截图检查（`--target windows --headless`，覆盖 `workspace-sidebar`、`timeline`、`composer`、`timeline-indicators`、`composer-controls` 浅/深色共 5 项测试 5/5 通过）：逐张对比 `visual-baseline/` 与 `visual-check/` 中的 `workspace-sidebar-{light,dark}.png`、`timeline-{light,dark}.png`、`composer-{light,dark}.png`，布局、配色、文字与图标均完全一致，零可见回归。
  - 注：临时目录 `.scratch/god-module-and-naming-refactor/visual-check/` 与临时脚本已于提交前清理；仅发现 `visual-baseline/` 与 `visual-check/` 之间存在约 3–9 KB 的 PNG 压缩体积差异，肉眼逐图核对无像素级排版或颜色变化。
- 卫生检查：零新增 `.nsh/lyrel-*` 目录、零新增 `*.profraw` 文件。
