# 02: src/ui/ 语义图表封装（nsh/base/plot）与 UI Gallery 展示

**What to build:** 在共享 UI 层封装 `nsh/base/plot` 语义图表组件，为跨端 **Usage report** 可视化提供唯一合规入口，并在 UI Gallery 调试页验证亮/暗模式下的典型、空态与高用量警告态渲染。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 在 `src/ui/` 封装 `nsh/base/plot` 语义图表组件（覆盖配额窗口对比、进度条与分布展示所需原语），配色严格取自语义 Token（`chart-1`..`chart-5`、`muted-foreground`、`border`），严禁裸色值，并支持 reduced motion 降级。
- [x] 严格遵守 `src/ui/` 三条红线：零反向依赖 `src/pages/` 或 `src/store/`；暴露唯一图表封装出口，使 `src/usage/` 等业务模块无需直接导入 `nsh/base/plot`。
- [x] 同步更新 UI Gallery 调试页，在亮/暗两种配色下渲染新图表封装组件的典型数据态、空态与高用量警告态，并保持 `locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等。
- [x] 补齐显式桌面（`platform: "windows"`）与移动（`platform: "ios"` / `"android"`）视口的无头组件测试；`nsh check`、`nsh build` 与相关 `nsh test` 全部通过。

## Comments

- 已审查全量 diff 与核心文件（`src/ui/plot/styles.ts`、`Plot.tsx`、`UsageCharts.tsx`、`PlotSection.tsx`、`Plot.test.tsx`、`src/ui/index.ts`、`locales/{en,zh-CN}.yml`）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `77831a8`，合并 commit `436d1db`）。
- 集成分支独立验证通过：`nsh check`（exit 0，`No type errors in .`）、`nsh build`（exit 0，`1.5 MB js, 5.7 MB bytecode, 55 assets`）、`nsh test src/ui/plot/Plot.test.tsx`（5/5 passed）、`nsh test src/ui/gallery/Gallery.test.tsx`（5/5 passed）。
- 审查亮点：1:1 封装 `nsh/base/plot` 原语并提供 `QuotaBarChart`、`QuotaGauge`、`UsageDistributionChart`；静态 Tailwind 查找表与 `buildPlotSemanticColorScale()` 严格使用语义 Token（零裸色值）；尊重 `reducedMotion`；未解构 `props` 遵循 NSH 响应式约定；中英翻译键 100% 对等（1689 keys）。
- 注：无头测试通过不代表真实窗口视觉渲染正确；实机浅/深色 × Normal/Reduced Motion 截图核销将在 Ticket 11 完成。
