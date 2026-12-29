# 02: 壳层、原生菜单、0-Host 欢迎页与 5 步左轨 Onboarding

- `Status: ready-for-agent`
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
