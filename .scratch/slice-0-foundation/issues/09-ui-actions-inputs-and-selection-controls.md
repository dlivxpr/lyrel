# 09: src/ui/ 操作、输入与选择控件族（12 控件）

**What to build:** 交付 12 个核心操作、输入、表单字段与选择控件（`Button`、`IconButton`、`Input`、`Textarea`、`Field`、`Checkbox`、`Switch`、`RadioGroup`、`ToggleGroup`、`Select`、`Combobox`、`ShortcutInput`），严格基于 `nsh/base` 一一包装并遵循浅/深色语义 Token 与双端密度规范，接入 UI Gallery 并完成无头交互与键盘测试。

**Blocked by:** 08: 三件套 SVG 图标体系（Icon、FileIcon、ProviderIcon）与 lyrel-native 不信任 SVG 清洗

**Status:** resolved

- [x] 每个控件均 1:1 包装对应 `nsh/base` 原语并完整样式化所有可见 part（`IconButton`、`Textarea`、`Field` 为基于原语与语义 Token 的组合控件），严禁 `Select` 用 `Popover` 拼接或 UI 层反向依赖页面/store。
- [x] 全部控件统一暴露 `variant`、`size`、正向形容词状态（如 `disabled`、`selected`、`open`、`loading`、`invalid`）及单对象事件负载（如 `onChange({ value })`、`onOpenChange({ open, reason })`）。
- [x] `Field` 统一管理标签、控件、说明文字、内联错误、异步 pending 与防重复提交门控；`Select` 与 `Combobox` 支持桌面 Popover 与移动端 **Sheet** 自适应（`presentation="auto"`）；Desktop/Mobile 尺寸与触摸热区下限严格对齐 `DESIGN.md`。
- [x] UI Gallery 展示全部 12 个控件的所有变体、尺寸与交互态（default/hover/pressed/focus/selected/disabled/loading/invalid）。
- [x] 无头 `nsh/test`（显式 Desktop 与 Mobile 视口、可访问性选择器）验证 trigger → selection/submission → result、键盘导航、disabled/error/loading 状态与 `Field` 防重复提交；`nsh check`、`nsh build` 与 `nsh test` 全部通过。

## Comments

- 已合入 `feat/slice-0-foundation`，提交 `3d48a81`（由 `6d27e8a` 快进合入分支 `ticket/09-ui-actions-inputs-selection`，无冲突；未暂存/提交未跟踪的 `ext/lyrel-native/Cargo.lock`）。
- 合并后验证全部通过：
  - `nsh check`：通过（`Checked lyrel-native`，`Built the Rust crate lyrel-native`，`No type errors in .`）
  - `nsh build`：通过（`159.9 KB js, 394.8 KB bytecode, 55 assets`）
  - `nsh test`：41/41 通过（13 个 Rust 单测 + 28 个 TSX 测试，含 `src/ui/controls/Controls.test.tsx` 的 8 项桌面/移动端交互与 Gallery 覆盖测试）
- 无头测试说明：NSH 0.11.0 headless 仅在 `platform: "linux"` 下派发原始 `KeyDown` 事件（`nsh-testing/src/headless/keyboard.rs` `delivers_raw_input`），因此 `ShortcutInput` 的按键录制/退格清除/Esc 取消测试在 `platform: "linux"` 桌面视口运行并验证通过。
