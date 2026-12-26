# 10: src/ui/ 导航、菜单、浮层与命令面板控件族（13 控件）

**What to build:** 交付 13 个导航、菜单、展开、浮层与命令面板控件（`Tabs`、`Menu`、`ContextMenu`、`Submenu`、`Popover`、`HoverCard`、`Tooltip`、`Dialog`、`AlertDialog`、`Sheet`、`Collapsible`、`Accordion`、`Command`），具备原生进出场动效、`reduceMotion` 降级、完整键盘导航与焦点恢复语义，接入 UI Gallery 并完成无头测试。

**Blocked by:** 09: src/ui/ 操作、输入与选择控件族（12 控件）

**Status:** resolved

- [x] 每个控件均 1:1 包装对应语义 `nsh/base` 原语并样式化全部可见 part（嵌套菜单必用 `Submenu`、`Tabs` 必用 `nsh/base` `Tabs`/`Tab` 与 `spring_move` 指示器），严禁用裸视图手搓替代。
- [x] 浮层控件（`Menu`、`ContextMenu`、`Popover`、`HoverCard`、`Dialog`、`AlertDialog`、`Sheet`、`Command`）采用原生 `popupStartingClass`/`popupEndingClass` 与动效 Token 并落实 `reduceMotion` 降级，模态层正确陷阱焦点、支持 Escape 关闭并将焦点恢复至触发元素。
- [x] 依赖悬停的控件（`Tooltip`、`HoverCard`）遵循双端交互规范：触摸端无纯 hover 关键操作；`Sheet` 在紧凑视口具备正确 detent 与下拉关闭体验。
- [x] UI Gallery 为全部 13 个控件提供可交互触发示例并支持在浅/深色与 Normal / Reduced Motion 下检视。
- [x] 无头 `nsh/test` 在显式 Desktop 与 Mobile 视口验证 trigger → open → 键盘导航 / 选择 / 提交 → 关闭并回焦点；`nsh check`、`nsh build` 与 `nsh test` 全部通过。

## Comments

- 已合入 `feat/slice-0-foundation`，提交 `40e7fea79aff48b7b7c32a9cf36d32fa9717dbc4`（由 `816e355` 快进合入分支 `ticket/10-ui-nav-menus-overlays-command`，无冲突；未暂存/提交未跟踪的 `ext/lyrel-native/Cargo.lock`）。
- 合并后验证全部通过：
  - `nsh check`：通过（`Checked lyrel-native (943ms)`，`Built the Rust crate lyrel-native (1.1s)`，`No type errors in .`）
  - `nsh build`：通过（`Built App.tsx into .nsh\out (229.2 KB js, 605.2 KB bytecode, 55 assets, 76ms)`）
  - `nsh test`：50/50 通过（13 个 Rust 单测 + 37 个 TSX 测试，含 `src/ui/overlays/Overlays.test.tsx` 的 9 项桌面/移动端交互、`reduceMotion` 与 Gallery 覆盖测试）
