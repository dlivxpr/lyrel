# 02: 壳层、原生菜单、0-Host 欢迎页与 5 步左轨 Onboarding

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01`

## 目标与背景

对齐 Paseo `v0.23.0` 顶层桌面壳层、原生应用菜单、无主机 `WelcomeScreen` 与 5 步左轨 `OnboardingWizard`（本工单中第 3 步的历史项目目录推荐保留插槽与空态引导，真实历史扫描由 Wave 3 工单 `16` 接入）。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 2 章](../paseo-ui-ux-reference.md)
- 对照截图：[01-onboarding-appearance.png](../screenshots/01-onboarding-appearance.png)、[02-onboarding-providers.png](../screenshots/02-onboarding-providers.png)、[03-onboarding-projects.png](../screenshots/03-onboarding-projects.png)、[03b-onboarding-orchestration.png](../screenshots/03b-onboarding-orchestration.png)、[04-empty-shell-new-workspace.png](../screenshots/04-empty-shell-new-workspace.png)
- 源码锚点：
  - `paseo/packages/app/src/components/welcome-screen/index.tsx`
  - `paseo/packages/app/src/onboarding/internal/{onboarding-modal.tsx, model.ts, setup-card.ts}`
  - `paseo/packages/app/src/shell-layout/{solver.ts, resizable-dock-frame.tsx}`
  - `paseo/packages/desktop/src/features/menu.ts`

## Lyrel 涉及文件与改动设计

1. **壳层持久化与 Focus mode**（`src/store/shell_store.ts`、`src/components/AppShell.tsx`、`src/pages/ShellWindow.tsx`）：
   - 侧栏默认宽度改为 `320`（范围 `200–600`，保证主区至少 `400`）并持久化到 `PersistedShellConfig`。
   - 新增 **Focus mode** 状态（快捷键 `Ctrl+Shift+F` / `Cmd+Shift+F`），在工作区路由下隐藏左右侧栏与顶栏 chrome，保留单一聚焦窗格与退出按钮。
   - 打开 `Settings` 时保留统一壳层快捷键与返回原工作区的导航历史，不破坏既有 `AppShell` 状态。
2. **原生桌面菜单**（`src/pages/ShellWindow.tsx`）：
   - 补齐 `File → New Window`（`CmdOrCtrl+Shift+N`）、`Edit` 标准项、`View`（`Zoom In/Out/Actual Size`、`Reload`/`Force Reload` 智能路由浏览器、`Toggle DevTools`、`Toggle Full Screen`）与 `Window`（`Minimize`/`Zoom`/`Close`，Windows/Linux 显式不绑定 `Ctrl+W` 给关闭窗口）。
   - 快捷键录制态期间自动禁用 Zoom 菜单 accelerator，避免冲突。
3. **0-Host `WelcomeScreen`**（新建 `src/components/WelcomeScreen.tsx`，挂载于 `AppShell.tsx`）：
   - 无任何 Host 配置时展示 `420pt` 居中欢迎屏：Logo、CLI 安装引导、连接按钮、版本号与右上角设置齿轮图标。
4. **5 步左轨 `OnboardingWizard`**（`src/onboarding/OnboardingWizard.tsx`、`src/onboarding/storage.ts`）：
   - 桌面改为固定 `880 × 640` 双栏卡片（左侧 `200pt` 步骤导轨），移动端隐藏第 5 步：
     1. **外观**：复用 9 套主题网格（`系统` 默认分半预览）。
     2. **提供方**：显示本机已安装 CLI 列表，支持行级启停开关、排序与进入详情。
     3. **项目**：`添加项目` 按钮 + 已添加项目行 + 历史项目推荐插槽（`16` 落地前不显示假数据）。
     4. **编排**：`启用工具`、`Lyrel 技能`（含 `选择技能`）、`安装 CLI` 三个开关（默认全开）。
     5. **移动端**（仅桌面/宽屏）：下载链接占位/二维码与 `WaysToConnect` 配对引导。
   - 触发门禁：`isConnected && hasHydratedWorkspaces && !hasProjects` 且未完成/未跳过时自动弹出；移动端不自动弹出；从 Settings 重开关闭时不覆盖 `completed`。
5. **i18n**：补齐 `locales/en.yml` 与 `locales/zh-CN.yml` 所有对应文案，登记 `DESIGN.md` Motion Inventory。

## 验收标准

- [ ] 拖拽调整侧栏宽度后重启应用，宽度精确恢复；主内容区宽度永远 `>= 400pt`。
- [ ] `Ctrl+Shift+F` 在工作区进入/退出 **Focus mode** 正常，退出后恢复原侧栏显隐状态。
- [ ] 0-Host 状态展示 `WelcomeScreen` 并可一键打开 Settings 添加主机。
- [ ] Onboarding 为 `880 × 640` 左轨 5 步卡片，`hasProjects === true` 时不自动弹出，重开关闭不破坏完成状态。
- [ ] 原生菜单在 Windows 下不拦截 `Ctrl+W`，Zoom/Reload/Full Screen 均可正常工作。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机对比 `01`、`02`、`03`、`03b`、`04` 截取 Light/Dark 下的 `WelcomeScreen`、`OnboardingWizard` 5 个步骤与壳层顶栏。

## Comments

- 检查点：基于 `bbd8382` 保存壳层、原生菜单、零 Host 欢迎页和引导的现有实现。桌面左轨、移动端四步、项目选择器与已登记项目列表已接入；首次引导保存当前步骤，完成时记录三个编排选项，Settings 重开关闭保留原状态。Windows/Linux 的关闭菜单不声明 `Ctrl+W`。原生应用菜单只保留已由 NSH `MenuRole` 或应用命令总线实现的操作；Zoom In/Out/Actual Size、Reload/Force Reload 和 DevTools 没有当前 NSH/应用 API 支撑，故未提供为死控件。
- 本次候选修正：Focus mode 下右侧 side pane 设为不可见，不再占用布局宽度；退出时保留之前右侧 pane 显隐状态。主工作区列最小宽度为 `400pt`，应用窗口最小宽度为 `1000pt`（左栏最大 `600pt` + 主区 `400pt`）。Shell hydration 直接设置 sidebar state，避免 `setSidebarOpen` 在宽度 hydrate 前写回默认值；首次 onboarding 从 hydrated 的 `currentStep` 初始化。
- 未达验收：Sidebar 宽度重启精确恢复尚未通过运行时验证；Focus 模式没有独立 Dock 单窗格 API/隔离，Settings 非菜单入口历史和工作区保活仍未完成；原生菜单全屏/窗口角色的实机行为未验证。Provider 行级启停、编排实际生效与技能选择、移动端下载/原地配对二维码未接入。历史项目继续按工单 `16` 范围保留空态。
- `nsh check`、`nsh build` 通过；定向测试 `nsh test src/onboarding/onboarding.test.tsx src/store/shell_store.test.ts src/components/shell.test.tsx src/pages/J01Parity.test.tsx --offline` 最终 23/23 通过。首次测试因缺少 `target/debug/lyrel-daemon.exe` 失败；构建 `crates/lyrel-daemon` 后重跑通过。
- 尚无 Lyrel / 隔离 Paseo.exe 实机对照或 Light/Dark × Normal/Reduced Motion 截图；本工单保持开放，未勾选验收。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
