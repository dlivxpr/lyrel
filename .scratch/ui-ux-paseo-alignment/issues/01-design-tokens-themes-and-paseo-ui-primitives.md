# 01: 设计 Token、默认 `system/pureBlack` 主题与 `src/ui/` Paseo 原语底座

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: none`

## 目标与背景

建立与 Paseo `v0.23.0` 视觉一致的 `src/ui/` 设计系统底座，作为后续全部页面重构的唯一控件与 Token 来源。本工单不改造业务页面布局，但必须保证已有页面在原语升级后通过全部编译、单测与视觉不退化检查。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 1 章](../paseo-ui-ux-reference.md)
- 对照截图：[19a-settings-appearance-dark.png](../screenshots/19a-settings-appearance-dark.png)、[19b-settings-appearance-light.png](../screenshots/19b-settings-appearance-light.png)
- 源码锚点：
  - `paseo/packages/app/src/styles/{theme.ts, derive-colors.ts, density.ts, identity-colors.ts}`
  - `paseo/packages/app/src/components/ui/{button.tsx, segmented-control.tsx, switch.tsx, status-badge.tsx, alert.tsx, control-geometry.ts}`
  - `paseo/packages/app/src/components/adaptive-modal-sheet.tsx`
  - `paseo/packages/app/src/components/settings/`

## Lyrel 涉及文件与改动设计

1. **主题与 Token 阶梯**（`src/ui/themes.ts`、`src/store/appearance_store.ts`、`theme.json`）：
   - 默认主题偏好改为 `"system"`；`"system"` 在暗色 OS 下映射到 `pureBlack`（`#000000`），同步修正 `system` 卡片分半预览配色。
   - 补齐 `nikus` 侧栏 `#222222`、`DEFAULT_CONTENT_MAX_WIDTH`（`820`）、`surface-4`、`foreground-extra-muted`、`tree-guide`、`surface-hover`、`surface-selected`、`surface-sidebar-hover`、`surface-sidebar-selected`。
   - 新增 OKLCH 派生 3 阶边框梯：`border`（暗 `1.09` / 亮 `1.12`）、`border-accent`（`1.16` / `1.20`）、`border-focus`（`1.36` / `1.44`）。
   - 新增双阶状态色：半透明无边框 `status-{success,warning,danger,merged}-tint`（Light `12%` / Dark `16%`）与独立高饱和 `status-dot-*`。
   - 新增 10 色 `identity-colors`（分离 fill 与 foreground 双表）供项目图标、工作区标签与 Browser Profile 共用。
2. **断点与密度模型**（`src/ui/density.ts`）：
   - 从单一 `platform.desktop` 判断升级为视口宽度断点（`600` / `720` / `992` / `1280`）+ pointer/touch 能力。
3. **核心基础原语**（`src/ui/`）：
   - `Button` / `IconButton`：切换为全胶囊圆角（`rounded-full`），纯图标按钮正圆，对齐 `sm`（指针 `28` / 触控 `32`）与 `md`（指针 `32` / 触控 `44`）。
   - 新增胶囊式 `SegmentedControl`（`track` / `pills` 两变体，支持 `fill` 与项级 tooltip）。
   - `Switch`：区分 pointer（`34×20`）与 touch（`44×26`）双尺寸轨道，支持 `null` 未知态。
   - `Badge` / `StatusPill`：统一提供 Paseo 无边框低透明 `status*Tint` 胶囊语义变体。
   - `Alert`：4 档密度（`xs/sm/md/lg`）、5 变体与关闭动作。
   - 新增 `AdaptiveModalSheet`：桌面居中 `surface0` 圆角 `12`（默认 `maxWidth: 520`, `maxHeight: 85%`, Header `minHeight: 64`, 遮罩 `rgba(0,0,0,0.55)`），紧凑视口自动切换 NSH `Sheet`。
   - 新增 `src/ui/settings/` 行原语族：`SettingsCard`、`SettingsRow`（`intrinsic`/`fill`/`paired`/`stacked`）、`SettingsSwitch`、`SettingsSelect`、`SettingsInput`、`SettingsDetailRow`、`SettingsItemRow`、`SettingsAddRow`、`SettingsCollapsibleRow`、`SettingsDetailHeader`、`SettingsInfoTip`、`SettingsSection`、`SettingsGroup`。
   - 新增 `DraggableList` 拖拽重排原语（供侧栏手动排序、Providers、Agent Profiles、Usage 卡片复用）。
   - `src/ui/shell/WindowDragBar.tsx`：桌面顶栏高度收紧为 `36pt`（`BAR_HEIGHT.pointer = 36`），保留 Windows 原生标题栏安全边距与 Mica 材质。
   - 同步更新 `DESIGN.md` 第 2–5 节与第 7 节 Motion Inventory。
   - 维护 `src/ui/` Gallery 视图展示全部新原语（Light & Dark）。

## 验收标准

- [ ] 默认新安装配置下，浅色 OS 启动呈 `light`、暗色 OS 启动呈 `pureBlack`，主题卡片 `系统` 为准确浅/纯黑分半预览。
- [ ] 全站 `Button` / `SegmentedControl` / `IconButton` / `StatusBadge` 呈现 Paseo 全胶囊/正圆/半透明底样式，无原始 hex 色值散落在 `src/ui/` 控件文件外。
- [ ] `AdaptiveModalSheet`、`src/ui/settings/` 行原语族、`DraggableList` 在 Gallery 视图中覆盖全部变体、尺寸、禁用/焦点/键盘态。
- [ ] 桌面 `WindowDragBar` 高度为 `36pt`，拖拽区域与按钮点击区无冲突，标题栏按钮安全边距正常。
- [ ] `src/ui/` 无任何指向 `src/pages/` 或 `src/store/` 的反向依赖。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test` 全部通过。
- Windows 11 实机 `nsh run --target windows` 截取 `src/ui/` Gallery（Light/Dark × Normal/Reduced Motion），对比 `19a`/`19b` 检查圆角、对比度、字号与 `Switch` 几何。

## Comments

已在提交 `82608a7218` 中完成 Paseo 对齐的语义主题 Token、`system/pureBlack` 默认主题、视口密度断点、胶囊控件、自适应弹层/Sheet、Settings 原语、Alert、DraggableList 与 Gallery 覆盖。后续修复将身份色从源码 raw hex 改为语义主题 token，并把 token 同步加入 `buildNshThemeForPreset()` 的运行时 light/dark 表；`AdaptiveModalSheet` 已移除关闭时占布局的外层 `flex-1`。本轮 `nsh check`、`nsh build`、Gallery/Controls/themes focused tests 已通过。完整 `nsh test` 与本次合并后的 Windows Light/Dark × Normal/Reduced Motion 视觉对照仍未验证，因此保持 `Status: ready-for-agent`。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
