# 17: P1 移动端与 `< 600pt` 紧凑视口全面对齐（壳层、悬浮胶囊、3-Panel 与工作区）

- `Status: wontfix`
- `Wave: Wave 3`
- `Priority: P1`
- `Category: 纯客户端`
- `Blocked by: 01, 03, 05, 06, 07, 08, 09, 10`

## 目标与背景

在 P0 桌面端全部对齐完成后，将移动端（iOS/Android）与 `< 600pt` 紧凑视口全面对齐 Paseo：统一 `600pt` 断点、替换固定底栏导航为 Paseo 无底栏 3-Panel 边缘滑动抽屉、实现 `PhoneSidebarChrome` 悬浮胶囊与长按 `+` FAB、`MobileWorkspaceTabSwitcher`、`SheetPane`、`AgentSettingsDrawer`、Settings 移动卡片岛推栈与 3 布局终端虚拟键盘栏。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 1.2、3.1、3.3、4、5.2、6、7 章](../paseo-ui-ux-reference.md)
- 源码锚点：
  - `paseo/packages/app/src/components/sidebar/phone/`
  - `paseo/packages/app/src/mobile-panels/`
  - `paseo/packages/app/src/command-center/fullscreen.tsx`
  - `paseo/packages/app/src/screens/workspace/{compact-workspace-header/, sheet-pane/}`
  - `paseo/packages/app/src/components/agent-settings-drawer.tsx`
  - `paseo/packages/app/src/terminal/runtime/terminal-virtual-keyboard.ts`
  - `paseo/packages/app/src/git/jump-to-file/index.tsx`

## Lyrel 涉及文件与改动设计

1. **统一 `600pt` 断点与无底栏 3-Panel 抽屉**（`src/components/MobileShell.tsx`、`src/ui/density.ts`）：
   - 将原 `700pt` 切换阈值统一为 `600pt`（与 NSH `DockArea` 默认 compact 阈值完全一致）。
   - 移除固定底部 3-Tab 栏（`mobile-panel-switcher`），改为覆盖式左（`agent-list`）/中（`agent`）/右（`file-explorer`）边缘滑动抽屉（含半透明遮罩与 `BackHandler` 返回支持）。
2. **`PhoneSidebarChrome`**（新建 `src/components/PhoneSidebarChrome.tsx`）：
   - 顶部左侧品牌 Lockup + 右上悬浮胶囊（显示偏好 + 主机）。
   - 底部左侧悬浮胶囊（搜索 / 设置 / 更多 Sheet 含 Usage、Archived、Schedules、Plugins、Add project、Help）+ 右下 **`FloatingPlusLauncher`**（短按新建工作区；长按 `180ms` 滑动弹出最近 3 个 `(project, host)` 快速启动胶囊，附 `Haptics`）。
3. **紧凑工作区、全屏 Command Center 与 `SheetPane`**：
   - `CompactWorkspaceHeader` + **`MobileWorkspaceTabSwitcher`**（计数徽章打开可搜索标签 Sheet + 行内菜单 + 底部新建智能体/终端）。
   - **`SheetPane`** 临时浏览子智能体/文件（带 Back 与 `在标签页中打开` 提升按钮）。
   - `CommandCenterFullscreen`（顶部 `56pt` Scope 栏 + 反转列表 + 底部悬浮搜索框）。
   - **`AgentSettingsDrawer`** 多页 `AdaptiveModalSheet`（`Home` → 钻取 `Model`/`Select` 页）。
4. **Settings 移动推栈、Diff FAB 与 3 布局终端键盘辅助条**：
   - `SettingsPage` 在 `< 600pt` 切换为圆角 `16pt`、最小高 `52pt` 卡片岛单列根列表 + 推栈详情。
   - Diff 查看器新增悬浮 **`JumpToFile`** FAB 打开更改文件树 Sheet；Review 新增 `ReviewCommentSheet`。
   - `TerminalAccessoryBar.tsx` 升级为 3 档响应式布局（宽 1 行 `>= 660px` / 标准 2 行 / 窄 3 列 4 行 `< 300px`），补齐粘性 **`Alt`/`Shift`/`Ctrl`**、**`Enter`**、软件键盘显隐切换与选区悬浮 **`Copy`** 胶囊。

## 验收标准

- [ ] 桌面窗口缩窄至 `< 600pt` 与 `ios`/`android` headless 测试下均平滑切入紧凑模式，无底栏遮挡。
- [ ] `FloatingPlusLauncher` 短按与长按 `180ms` 滑动快速新建工作区均按预期触发。
- [ ] `MobileWorkspaceTabSwitcher`、`SheetPane`、`AgentSettingsDrawer`、`CommandCenterFullscreen` 与 `JumpToFile` FAB 交互闭环。
- [ ] `TerminalAccessoryBar` 在 3 种宽度档位下均完整可用，支持粘性 `Ctrl`/`Alt`/`Shift` 修饰键。
- [ ] 全部触控目标满足 `>= 44×44pt`（iOS）/ `>= 48×48dp`（Android）。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（显式包含 `platform: "ios"` / `"android"` 视口 headless 测试）。
- Windows 11 窄窗（`390×844` / `520×800`）实机视觉检查并如实标注真机 iOS/Android 尚未实测。

## Comments

- 2026-12-30：完成有界 Ticket 17 客户端切片：统一 `600pt` 紧凑断点（`src/ui/density.ts` 与移动壳层共用），紧凑壳层移除固定底部三栏并保留三 Panel 原生滑动/BackHandler，头部提供侧栏/信息 Panel 入口；终端辅助栏加入 `wide`/`standard`/`narrow` 确定性布局投影、`Enter`、粘性 `Ctrl`/`Alt`/`Shift`、键盘聚焦按钮与可用时的复制胶囊，并补充英中 locale 与 Motion Inventory。
- 已知未实现：`FloatingPlusLauncher` 长按快速启动与 Haptics、`MobileWorkspaceTabSwitcher`/`CommandCenterFullscreen`/`AgentSettingsDrawer`/`JumpToFile`/`ReviewCommentSheet`、Settings 移动推栈、真实终端选区 API（复制按钮回退为复制终端文本）、软件键盘隐藏 API，以及真机 iOS/Android 视觉验证；本切片不宣称 live visual signoff。

- 集成分支复验：`nsh check`、`nsh test src/ui/density.test.ts src/components/mobile_shell.test.tsx src/components/terminal_utils.test.ts --offline`（15/15）及 `nsh test src/components/terminal_pane_e2e.test.tsx --offline`（2/2）通过；`git diff --check` 通过。Windows 窄窗/Light-Dark 实窗证据仅覆盖当前隔离运行的欢迎页、Settings、Command Center，真机 iOS/Android 视觉仍未测。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
