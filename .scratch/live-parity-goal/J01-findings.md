# J01 Findings：Lyrel 实机对账问题清单

- **基线证据截图**：
  - `evidence/j01-lyrel-before-home.jpg`
  - `evidence/j01-lyrel-before-onboarding.jpg`
  - `evidence/j01-lyrel-before-appearance.jpg`
- **运行期 NSH 控制台告警**：无（`task-98` 日志干净）。

## 确认需修复的问题

### `J01-F01`（高 · NSH 响应式违规）：`WindowDragBar` 在组件体内一次性读取 `titleBar()` 和 `props.safeLeft`/`safeRight`
- **位置**：`src/ui/shell/WindowDragBar.tsx:25-44`
- **现象**：调用方（`NewWorkspaceScreen.tsx:459-464`、`WorkspaceScreen.tsx:1068-1073`）传入响应式的 `safeLeft={!props.sidebarOpen}` / `safeRight={!sidePaneOpenSignal()}`，但 `WindowDragBar` 在组件体只读了一次快照，切换侧栏或右侧栏后顶部安全边距永不更新。
- **修复**：改为在 JSX 绑定中响应式读取 `props.safeLeft`、`props.safeRight`、`titleBar()`。

### `J01-F02`（高 · 状态与持久化不同步）：`COMMAND_IDS.themeToggle` 旁路 `appearance_store`
- **位置**：`src/components/AppShell.tsx:380-386`
- **现象**：通过原生菜单 `View` → 切换外观或命令中心触发 `themeToggle` 时，直接调用 `setColorScheme(...)` 而非 `setThemePreset(...)`，导致 `Settings → 外观` 中的主题选中态不同步，且刷新/重启后设置丢失。
- **修复**：改为调用 `setThemePreset(effectiveColorScheme() === "dark" ? "light" : "dark")`。

### `J01-F03`（中 · 持久化状态破坏）：重开 Onboarding 时点关闭将 `completed` 覆盖为 `skipped`
- **位置**：`src/onboarding/OnboardingWizard.tsx:727-766`
- **现象**：当用户已完成引导并在 `设置 → 通用 → 重新打开欢迎指南` 重新打开后，点击底部 `关闭` 按钮（或按 Escape）仍触发 `skipOnboarding()`，将持久化的 `status: "completed"` 篡改为 `status: "skipped"`。
- **修复**：当 `props.reopened` 为 `true` 时，关闭动作仅关闭弹窗（`props.onOpenChange?.(false)`）而不改写已完成状态。

### `J01-F04`（中 · 表单不可正常编辑）：外观设置字号 `<Input>` 无法退格编辑两位数
- **位置**：`src/pages/SettingsPage.tsx:443-522`
- **现象**：`uiFontSize` / `contentFontSize` / `codeFontSize` 直接受控于范围校验后的数字 signal；用户输入退格将 `"14"` 改为 `"1"` 时因小于最小值直接被忽略并回弹，无法正常输入新的两位数（如 `"16"`）。
- **修复**：引入本地草稿 signal（支持自由输入/退格），合法数值实时同步至 `appearance_store` 预览，失焦或回车时做边界夹紧并归一化回草稿。

### `J01-F05`（中 · 视觉预览缺口）：`syntaxTheme` 实时预览无配色变化，且 `system` 主题卡未渲染分半预览
- **位置**：`src/pages/SettingsPage.tsx:354-428, 528-597`
- **现象**：
  1. 切换 `高亮主题` 下拉框时，实时预览代码块仅更新顶部标签文本，代码背景与关键字/字符串/标识符色彩完全不变。
  2. `系统` 主题卡片未响应 `opt.preview.isSplitSystem`，未呈现浅/深双半对比预览。
- **修复**：为 `syntaxTheme` 预览卡片提供基于所选高亮主题的语义配色方案（背景/关键字/标识符/字符串/注释实时切换），并在 `system` 主题卡中渲染左右浅/深分半色块预览；同时将通用设置中的 `locale` 选择持久化到 `Storage`。
