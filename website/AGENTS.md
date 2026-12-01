# website/ 工作指南

Lyrel 公开文档站：Astro + Starlight，部署到 GitHub Pages（`https://dlivxpr.github.io/lyrel/`）。
本目录是独立 npm 工程，与 Rust workspace 无关；不要在这里运行 cargo。

架构决策见 `docs/adr/0005-github-pages-docs-with-astro-starlight.md`（仓库根相对路径，下同）。

## 常用命令

| 目的 | 命令 |
| --- | --- |
| 安装依赖（锁定） | `npm ci` |
| 本地开发 | `npm run dev` |
| 生产构建 | `npm run build` |
| 静态输出校验（交付门禁） | `npm run verify` |
| 构建 + 校验 | `npm test` |
| 类型检查 | `npm run check` |

交付标准：`npm run build` 成功、`npm run verify` 全绿、`npm run check` 零错误。
构建日志中 `[content] Entry docs → 404 was not found.` 是 Starlight 探测自定义 404 页的
上游固有提示（getEntry('docs','404')），无自定义 404 页时每次构建出现一次，属已知良性警告；
不要为消除它添加 `src/content/docs/404.mdx`——那会与注入的 `/404` 路由冲突并产生新的警告。

## 站点结构（单一事实来源）

`src/lib/site-structure.mjs` 集中定义：站点源 `SITE_ORIGIN`、部署基路径 `SITE_BASE`（`/lyrel`）、
四个 section（topic）、Guide 的固定目录→分组映射、旧 slug 重定向表、内部文档路由排除表。
`astro.config.mjs`、rehype 插件和校验器都从这里读取；切换自定义域名只改这两个常量。

四个 top-level section 及各自路由前缀（不含语言前缀）：

| section | 侧栏 landing | 包含的目录/路由 |
| --- | --- | --- |
| 使用指南 Guide | `guide/` | `introduction`、`getting-started/*`、`window/*`、`terminal/*`、`agents/*`、`remote/*`、`git/*`、`customization/*` |
| CLI | `cli/` | `cli/*` |
| 参考 Reference | `reference/` | `reference/*`（`reference/architecture` 迁至 `developers/architecture`） |
| 开发者 Developers | `developers/` | `developers/*` |

侧栏由 `starlight-sidebar-topics` 按 section 隔离（含 prev/next，经
`src/plugins/starlight-topic-pagination.mjs` 修正 base 下的分页泄漏）。各 section 的页面经
autogenerate 按目录自动收录：**新增内容页不需要、也不允许修改 `astro.config.mjs` 或
`site-structure.mjs`**；空目录分组自动隐藏，首个页面落地即出现。新增分组（目录）才需要维护者改共享配置。

## 内容契约（内容切片只动自己的内容文件）

1. **文件位置**：中文页 `src/content/docs/<slug>.mdx`，英文页 `src/content/docs/en/<slug>.mdx`，
   slug 一一对应（双语 1:1，校验器强制）。保留 Mintlify 旧 slug（如 `window/sidebar`），
   URL 即 `/<slug>/` 与 `/en/<slug>/`。
2. **frontmatter**：`title`、`description` 必填；同目录内排序用 `sidebar.order`（小组内按旧
   docs.json 顺序编号）；landing 页用 `sidebar.label: 概览/Overview`。英文页 frontmatter 同样用英文。
3. **组件映射**（Mintlify → Starlight，均从 `@astrojs/starlight/components` 导入）：
   `<CardGroup>` → `<CardGrid>`；`<Card title icon href>` → `<Card title icon>` + 卡内 Markdown 链接
   （0.43 的 Card 无 `link` 属性）；`<Steps><Step title>` → `<Steps>` + 有序列表；`<Tabs><Tab title>` →
   `<Tabs><TabItem label>`；`<Note>/<Tip>/<Warning>` → `<Aside type="note/tip/caution">`；
   `<AccordionGroup><Accordion title>` → `<details><summary>`。图标只用 Starlight 内置图标名。
4. **链接**：一律写**不带 base 的根相对路径**（如 `/getting-started/installation/`），
   `src/plugins/rehype-lyrel-links.mjs` 在构建期统一加 `/lyrel` 前缀并映射旧 slug；
   不要在内容里硬编码 `/lyrel`。只允许链接**已存在**的页面；指向尚未迁移页面的链接暂写
   GitHub 源码地址 `https://github.com/dlivxpr/lyrel/blob/main/docs/<path>.mdx`（保留原 `#锚点`），
   目标页落地后改回内链（可 grep `blob/main/docs/` 找出全部待转换链接）。旧 slug
   （`/window/command-palette`、`/reference/architecture`）由 `LEGACY_LINK_REDIRECTS` 统一处理，
   目标页存在时自动生成静态重定向页，内容里不要直接写旧 slug。
5. **资产**：共享图片放 `public/assets/`，内容中以 `/assets/<file>` 引用（同样自动加 base）。
   品牌源文件在仓库 `docs/brand/` 与 `assets/`；站头弧标为 `src/assets/lyrel-mark-{light,dark}.svg`。
6. **锚点**：保留原文 `<a id="..."></a>` 显式锚点与标题文字，外部深链才能存活。
7. **翻译**：英文页必须是全量翻译——保留全部细节、表格、代码块、命令与 flag，不摘要、不删减；
   术语对齐根 `GLOSSARY.md`（侧面板=side panel、侧边栏=sidebar、工作区=workspace、工作树=worktree、
   窗格=pane、内容感知 Diff=Content-Aware Diff、即时导航=Instant Navigation；「浏览器」工具不译作
   built-in browser）。禁止依赖 Starlight 未翻译回退（校验器逐页检查回退横幅）。
8. **首页与 404**：`index.mdx`（splash）是基础首页，自定义首页属 #500；不要新建
   `docs/404.mdx`（见上文已知警告）。

## 校验器（`scripts/verify-build.mjs`）

只检查 `dist/` 编译产物，不耦合实现细节。覆盖：双语路由 1:1、零未翻译回退横幅、`<html lang>`
与语言切换器、topics 切换器恰好四个 section、侧栏树与 prev/next 不跨 section、base 下全部
内链/锚点/资产可解析（拒绝裸相对链接与缺 base 链接）、内部工程文档（adr/research/ 等）零泄漏、
Pagefind 双语索引、旧 slug 重定向页、首页四 section 入口。新增检查只加在产物契约层。

## 边界

- 仓库根 `docs/` 的 Mintlify 原文在 #507 前保持只读，不在本工程内复制或改写。
- 不实现 #500 自定义首页与其他内容工单；内容切片（#501–#505）只新增各自的内容文件。
- 视觉对齐根 `docs/design-system.md` 纸墨色板（`src/styles/custom.css`），不引入 tty7/Mintlify 绿色风格。
