# 06: 共享 UI 层 DiffView 与 Editor 1:1 包装（语义 Token、无障碍与 UI Gallery 检验）

**What to build:** 在共享 UI 层按照 `DESIGN.md` 三条红线完成 `nsh/base` `DiffView` 与 `Editor` 的 1:1 封装，使其全面采用 Lyrel 语义 Token、动效与无障碍规范，并在 UI Gallery 中提供浅/深色校验入口供后续代码工作流面板直接组合。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 遵守 `DESIGN.md` 三条红线，在 `src/ui/` 中 1:1 包装 `nsh/base` `DiffView`（支持 `split`/`unified`、词级行内高亮、Hunk 折叠展开、`annotations`/`renderAnnotation`/`renderAddAnnotation`、`hunkBounds`、`revertHunk`/`acceptHunk`、`selectLineOnPress`）并全部映射语义 Token（含 `diff-add`、`diff-add-foreground`、`diff-remove`、`diff-remove-foreground`）。
- [x] 在 `src/ui/` 中 1:1 包装 `nsh/base` `Editor`（支持语法高亮、代码折叠、查找替换、软换行、行号、只读/可编辑切换、诊断与内联 block 槽位），全部表面与光标/选区色取自语义 Token，遵循 `reduceMotion` 且具备完整键盘焦点与无障碍属性。
- [x] 确保共享 UI 层零反向依赖页面或 store，主题定义外零裸色值或调色板类；在 `src/ui/` Gallery 增补 `DiffView` 与 `Editor` 演示节，并同步更新 `locales/en.yml` 与 `locales/zh-CN.yml` 保持 100% 键对等。
- [x] 通过 `nsh check`、`nsh build` 及覆盖新包装控件与 Gallery 的无头 `nsh test`（显式 Desktop 与 Mobile 视口）。

## Comments

- 已审阅完整 diff 并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `2961bab`）。
- 集成支线独立验证通过：`nsh check`（0 errors）、`nsh build`（`952.1 KB js, 3.4 MB bytecode, 55 assets`）、`nsh test src/ui/code/Code.test.tsx`（5/5 passed）、`nsh test src/ui/gallery/Gallery.test.tsx`（5/5 passed）。
- 说明：`nsh/base` `Editor` 的 `accessibilityLabel` 挂载在内层可聚焦文本框节点；实机浅/深色 × Normal/Reduced Motion 视觉核销留待 Ticket 12 执行。
