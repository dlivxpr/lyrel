# 文档站工作指南

`website/` 是独立的 Astro + Starlight npm 工程。根 `docs/` 保留内部工程文档，公开双语内容仅从 `src/content/docs/` 加载。决策见仓库根 `docs/adr/0005-github-pages-docs-with-astro-starlight.md`。

## 开发与验收

- 锁定安装使用 `npm ci`；`npm run dev` 提供开发服务器，`npm run preview` 预览生产产物。
- 交付前运行 `npm run check` 与 `npm test`。前者须零错误、零警告；后者构建后验证完整页面清单、双语路由、同语言内链与锚点、栏目隔离、搜索产物和内部资料排除。
- Pagefind 搜索需在生产预览中验证；开发服务器不提供完整索引。涉及布局时实际检查亮暗主题、语言切换和窄屏。
- Starlight 无自定义 404 内容时会输出一次 `Entry docs → 404 was not found.` 提示，不影响默认 404 产物；不要增加会与其路由冲突的 `src/content/docs/404.mdx`。
- 本目录改动不需要运行 Cargo。独立 Docs workflow 验证 PR，合入 `main` 后经 GitHub Actions Pages 发布；首次发布前由维护者在仓库设置选择 GitHub Actions 作为 Pages source。

## 内容与导航

- 公开页面面向当前使用或开发任务，优先短段落、步骤、表格与可执行示例；删除重复背景、内部实现叙述、历史验收记录和逐版本变更日志。决策与历史证据链接 GitHub issue／ADR，不在指南正文展开。
- 中文直接放 `src/content/docs/<slug>.mdx`，英文放 `en/<slug>.mdx`；同一 slug 成对维护，保持标题层级、示例、行为限制和显式锚点一致。术语沿用根 `GLOSSARY.md`。
- frontmatter 使用 `title`、`description` 与 `sidebar.order`；栏目概览排在本栏目首位。新增页面由固定目录分组自动收录，无需逐页编辑导航配置。
- 四个栏目为 Guide、CLI、Reference、Developers。目录归属与栏目映射以 `src/lib/site-structure.mjs` 为准；新增栏目或目录分组时才调整共享配置。完整公开路由验收清单位于 `scripts/verify-build.mjs`。
- 内链写不带部署 base 的根相对路径；英文显式加 `/en/`。构建插件只添加 base、映射旧 slug，不推断语言。组件使用 `siteUrl()`，首页组件使用 `homeHref()`。
- 公共静态资产放 `public/assets/`，内容引用 `/assets/...`。品牌几何源在仓库根 `docs/brand/`；视觉沿用 `docs/design-system.md` 的纸墨色板。
- 保留既有显式锚点；翻译标题后核对生成 ID 与深链。架构页位于 `developers/architecture`；旧架构页与命令面板路径的重定向由共享配置生成。
- 原生 Starlight 组件从 `@astrojs/starlight/components` 导入：`CardGrid` / `Card`、`Steps` 配有序列表、`Tabs` / `TabItem label`、`Aside type`；折叠内容使用 `details` / `summary`。Card 链接放正文，图标使用组件支持的名称。
- 站头覆盖和首页 Hero 通过官方组件入口接入。首页保留 `hero: {}`，避免重复 PageTitle；组件内容使用 `not-content` 隔离 Markdown 排版间距。真实截图替换见 `src/components/home/README.md`。
- UI 翻译放 `src/content/i18n/`；中文 Pagefind 文案需单独维护 `pagefind.*`，不能只依赖默认 Starlight 翻译。

内部 ADR、研究、分诊、工作台基线不作为站点页面发布；需要时链接 GitHub 原文。历史 CHANGELOG 与基准验收报告保持原样。
