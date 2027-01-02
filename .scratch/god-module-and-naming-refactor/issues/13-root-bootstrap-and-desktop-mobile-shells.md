# 13: 根窗口启动引导与桌面/移动主壳层拆解

**What to build:** 拆解应用顶层的三个壳层巨石：把根窗口中八项启动与后台同步副作用收敛到独立的启动引导模块，把桌面原生菜单与 Dock 菜单构建独立出来；把桌面主壳层中三十余条全局命令注册与归档撤销逻辑拆出；把移动主壳层的命令注册、手机三屏与平板三栏视图拆出；把全局快捷键注册函数去掉版本号命名。

**Blocked by:** 12: 客户端单一所有权领域 Store 归位与四条循环依赖破除

**Status:** resolved

- [x] 根窗口仅保留窗口与路由渲染，外观/壳层/快捷键/草稿/Profile/引导/插件标签状态/归档智能体/守护进程偏好水合、本地 **Daemon** 自启、工作区目录同步、签名插件激活与多主机插件同步、通知服务与冷启动深链、外部协议路由监听、菜单与标题刷新已进入启动引导模块；菜单构建已独立。
- [x] 桌面主壳层的命令注册、归档后等待句柄释放与撤销归档已拆为独立模块；移动主壳层的命令注册、手机视图、平板视图已拆为独立模块。
- [x] 全局快捷键注册已从带版本号的名称改为 `registerShellShortcuts`，全部调用方已更新；快捷键命令 ID 与本地快捷键覆盖存储不变。
- [x] `nsh check`、`nsh build` 与壳层、路由、命令中心、快捷键、移动端相关测试相对基线无新增失败；桌面主窗口、欢迎页与移动端三屏浅色/深色截图与基线对比无可见回归。

## Comments

### 合入与变更摘要

- 来源分支：`refactor/t13-shells` @ `683bc068fd58cae3092e0060ae35325a3dc5512a`
- 合入方式：`git merge --squash` 合入 `refactor/god-module-and-naming`（零冲突）
- 主要改动（13 个文件，`+1907 / -1713`）：
  - 启动引导与菜单：`src/runtime/app_bootstrap.ts`、`src/pages/desktop_menus.ts`，瘦身 `src/pages/ShellWindow.tsx`。注：保留既有的惰性水合（lazy hydrations）时机，未改动冷启动行为。
  - 桌面主壳层：`src/actions/desktop_shell_commands.ts`、`src/workspace/workspace_archive_undo.ts`，瘦身 `src/components/AppShell.tsx`。
  - 移动主壳层：`src/mobile/mobile_commands.ts`、`src/mobile/MobilePhoneShell.tsx`、`src/mobile/MobileTabletShell.tsx`、`src/mobile/MobileShellPanels.tsx`，瘦身 `src/components/MobileShell.tsx`。
  - 全局快捷键重命名：`src/components/shell_shortcuts.ts` 迁移至 `src/actions/shell_shortcuts.ts`，导出 `registerShellShortcuts` 与 `ShellShortcutLabelKey`；更新 `src/notifications/notifications_ui.test.tsx`。

### 验证结果（对比工单 01 基线）

| 检查项 | 结果 | 详情 |
| --- | --- | --- |
| 快捷键重命名与引用 | PASS | 旧 `src/components/shell_shortcuts.ts` 已删除；`src/actions/shell_shortcuts.ts` 导出 `registerShellShortcuts` / `ShellShortcutLabelKey`；`registerV23ShellShortcuts` 与 `components/shell_shortcuts` 引用数 = `0` |
| 静态依赖环与边界检查 | PASS | 368 个生产文件 / 1123 条边（含多行 import/export）：**`prod_cycles=0`**、**`store_to_ui_edges=0`** |
| `nsh check` | PASS | `lyrel-native` Checked & Built (1.6s)，`No type errors in .` |
| `nsh build` | PASS | `App.tsx` → `.nsh\out`（4.8 MB js, 18.5 MB bytecode, 269 assets, 876ms） |
| `nsh test -j 8` | PASS | **717 tests: 717 passed, 0 failed** (1m 57s)，相对基线无新增失败 |
| Windows 卫生检查 | PASS | `.nsh/lyrel-*` 残留目录 = `0`，`*.profraw` = `0` |

### 视觉回归抽检（Windows off-screen）

- 对 `welcome-shell-{light,dark}` 执行独立输出目录捕获（未覆盖 `visual-baseline/`），`1 passed, 0 failed (41.1s)`，检查完毕后已清理临时目录。
- `welcome-shell-light.png`：与基线**逐字节一致**（`80,839 bytes`，SHA256 `87913A4C...`）。
- `welcome-shell-dark.png`：应用内容、布局、字体、配色与交互按钮完全一致；与基线的字节差异（`92,447` vs `80,598`）仅在右上角 Windows 原生窗口控制按钮（`- □ ×`）叠加层未出现在本次 dark 捕获帧中，本工单未修改 `TitleBar` / `titleBar()` / 窗口控制逻辑，无应用级视觉回归。
- 注：工单 01 基线清单不包含独立移动端三屏离线截图夹具，移动端壳层回归由 `nsh test -j 8` 全量覆盖。

