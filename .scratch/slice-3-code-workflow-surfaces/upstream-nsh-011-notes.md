# NSH `0.11.0` 上游观察笔记（Slice 3）

仅记录在 Slice 3 实机验证中已确认、具备最小复现的 NSH `0.11.0` 本体缺陷；不包含业务层封装缺陷（如 `Badge.tsx` 反应式子项未解包与 `theme.json` 浅色 `warning` 对比度，二者已在本票直接修复）。

## 1. `DiffView`：`renderHunkActions` 浮层未预留行高，紧邻其下的行内 `annotation` 会裁切按钮底部

- **平台与版本**：Windows 11，NSH `0.11.0`，`nsh test --target windows`
- **最小复现**：
  - 打开 `src/components/Slice3VisualFixture.tsx`（`mode: "diff"`），运行：
    `nsh test --target windows src/components/slice3_visual_capture.test.tsx`
  - 在某个 Hunk 起始行（例如示例中的 `src/watcher.ts` `new L10`）同时渲染：
    - `renderHunkActions` 返回高度约 `24px` 的紧凑 `Button`（`minHeight: 24px`）
    - 紧接该行的 `annotations` 行内评论卡片
- **实测现象**（参见 `diff-light-normal.png`、`diff-dark-reduced.png`）：
  - `DiffView` 将 `renderHunkActions` 叠加在 Hunk 起始行右侧，但未按其实际高度扩展行高（代码行约 `20px`）。
  - 行内 `annotation` 卡片紧贴代码行底边渲染时，会遮挡/裁切 `Revert` / `Accept` 按钮底部约 `4–6px`。
- **当前处理**：
  - `src/diff/DiffReviewPanel.tsx` 已将 `renderHunkActions` 容器外边距收紧为 `py-0`，但未在业务层叠加脆弱负边距或固定高度 hack。
  - 待 NSH 上游为 `renderHunkActions` 预留行高或提供与 `annotation` 互斥的垂直锚点。
