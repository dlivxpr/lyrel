# 11: src/ui/ 反馈、表面与数据集合控件族（12 控件）

**What to build:** 交付 12 个反馈、表面与数据集合控件（`Toast`、`Badge`、`StatusPill`、`Avatar`、`Surface`、`ListItem`、`Separator`、`Empty`、`Skeleton`、`Spinner`、`DataTable`、`Tree`），完整覆盖 Lyrel ADE 状态与模式语义色、双端密度及虚拟化键盘交互，接入 UI Gallery 并完成无头测试。

**Blocked by:** 09: src/ui/ 操作、输入与选择控件族（12 控件）

**Status:** resolved

- [x] `Toast`、`Avatar`、`DataTable` 与 `Tree` 1:1 包装对应 `nsh/base` 原语并样式化全部可见 part；`Badge`、`StatusPill`、`Surface`、`ListItem`、`Separator`、`Empty`、`Skeleton` 与 `Spinner` 仅使用语义 Token（含 ADE `success`/`warning`/`info` 与 `mode-*` 角色），零裸色值。
- [x] `ListItem` 区分桌面紧凑与移动端 `min-h-11` 密度并支持 `isHovered || revealsWithoutHover` 配对键盘/菜单路径；`Tree` 支持键盘展开/折叠/选择与 `reduceMotion` 兼容的展开动效；`DataTable` 覆盖空态、加载态与键盘选择；`Spinner`/`Skeleton` 仅使用原生动效（零 JS 定时器帧循环）。
- [x] UI Gallery 完整展示全部 12 个控件的所有变体、尺寸与状态（含实时触发 `Toast`、`Tree` 展开折叠与 `DataTable` 数据/空态/加载态切换）。
- [x] 无头 `nsh/test` 在显式 Desktop 与 Mobile 视口验证 trigger → result、键盘导航、空态/加载态/错误态；`nsh check`、`nsh build` 与 `nsh test` 全部通过。

## Comments

- 已合入 `feat/slice-0-foundation`，合并提交 `34d0ba5`（来自 `ticket/11-ui-feedback-surfaces-data` @ `45a3e8a`；`src/ui/index.ts` 自动无冲突合并，手工解决 `src/ui/gallery/Gallery.tsx`、`locales/en.yml`、`locales/zh-CN.yml` 的 3 处追加冲突并完整保留 Ticket 10 与 Ticket 11 双方内容；未暂存/提交未跟踪的 `ext/lyrel-native/Cargo.lock`）。
- 合并后验证全部通过：
  - `nsh check`：通过（`Checked lyrel-native (1.0s)`，`Built the Rust crate lyrel-native (1.2s)`，`No type errors in .`）
  - `nsh build`：通过（`Built App.tsx into .nsh\out (299.3 KB js, 835.6 KB bytecode, 55 assets, 93ms)`）
  - `nsh test`：57/57 通过（13 个 Rust 单测 + 44 个 TSX 测试，含 `src/ui/data/FeedbackData.test.tsx` 的 7 项桌面/移动端交互、`reduceMotion` 与 Gallery 覆盖测试）
