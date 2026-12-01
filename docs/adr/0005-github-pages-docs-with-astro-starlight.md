# 采用 Astro + Starlight 在独立目录托管 GitHub Pages 双语文档

- 状态：accepted

## 背景与决策

仓库原有公开文档沿用上游 Mintlify 配置（`docs/docs.json`、`docs/home.css`、`docs/index.mdx` 及 40 篇简体中文 `.mdx`），并混合存放内部工程文档（`docs/adr/`、`docs/design-system.md`、`docs/research/` 等）。Mintlify 为闭源托管方案，无法直接输出纯静态站点部署到 GitHub Pages，且原有视觉风格与首页动画剧场高度绑定上游 tty7。

我们决定：
1. **弃用 Mintlify，采用 Astro + Starlight**：在仓库独立子目录 `website/` 中维护文档站工程（使用 `npm` 与 `package-lock.json`），将公开文档迁入 `website/src/content/docs/`；原有 `docs/` 仅保留内部工程文档（ADR、设计规范、研究记录、工作台基线等），既保持 Rust 仓库根目录整洁，也不与 `AGENTS.md` 中「`docs/` 使用简体中文」的规则冲突。
2. **全量中英双语与独立简约视觉**：部署至 GitHub Pages（`https://dlivxpr.github.io/lyrel/`，保留随时切换自定义域名的配置），默认语言为简体中文（`/`），英文为 `/en/`，一期即交付全量公开页面的中英双语版本，不留未翻译回退页。视觉直接对齐 `docs/design-system.md` 的纸墨色板（暖白 `#FCFCFB` / 深炭 `#18181A` + 品牌蓝 `#1F6BF0` / `#78A8F5`）与 `lyrel-mark.svg`，采用分板块导航（使用指南 / CLI / 参考 / 开发者），首页去掉伪终端动画并预留亮暗真机截图替换位。
3. **独立 CI 与 GitHub Actions Pages 发布**：新增 `.github/workflows/docs.yml`，PR 仅在 `website/**` 改动时运行轻量构建检查，合入 `main` 后通过官方 GitHub Actions Pages 流程发布，不维护 `gh-pages` 分支；同时更新 `.github/scripts/ci-changes.cjs`，确保文档站改动不触发重型 Rust CI。

## 备选方案与取舍

- **被否决方案（继续留在 `docs/` 中混放 Astro 工程与内部 `.md`）**：会导致公开双语内容、前端配置文件与内部 ADR/研究笔记耦合在同一目录，增加排除规则复杂度，也会破坏 `docs/` 纯中文内部文档的清晰边界。
- **被否决方案（VitePress / Docusaurus）**：VitePress 不原生支持现有 40 篇 `.mdx` 中的 JSX 组件语法，迁移改写成本高；Docusaurus 偏重 React 应用栈，对纯 Rust 仓库而言前端维护负担偏大。
- **被否决方案（英文版仅翻译核心页、细页用 Starlight 回退）**：虽然前期工作量更小，但会导致英文读者在站内频繁遇到中英混排和回退提示，不符合面向国际使用者与开发者的统一体验目标。
