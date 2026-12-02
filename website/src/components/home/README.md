# 首页组件（#500）

双语首页由 `Home.astro` 组合，`src/content/docs/index.mdx`（中文）与
`src/content/docs/en/index.mdx`（英文）只传入 `locale`，文案与结构完全同源，
保证双语 1:1。样式集中在 `src/styles/home.css`（`lh-` 前缀），颜色只取
`src/styles/custom.css` 的纸墨 token，亮暗主题自动切换。

## 页面结构约定

- 两个首页 MDX 带 `hero: {}` frontmatter：这让 Starlight 走单面板 hero 分支，
  不再渲染默认 PageTitle 标题横带（避免与定制 Hero 出现重复 H1）。
- 首屏 Hero 是 Starlight 组件覆盖：astro.config.mjs 的 `components.Hero` 指向
  `src/components/home/Hero.astro`，只有带 `hero` frontmatter 的页面（即两个
  首页）会渲染它，文档页仍用默认 PageTitle。覆盖组件保留 `id="_top"` 锚点
  （Starlight PAGE_TITLE_ID），skip-link 与深链依赖它，不能删除。
- `Home.astro` 根节点带 `not-content` class：豁免 Starlight markdown 相邻兄弟
  margin 规则，保证 CTA 行与发丝线网格不错位。新增首页区块时保持在
  `.lh-home` 内，不要绕开该豁免。

## 用真实截图替换首屏 showcase

两个首页通过 `<Home>` 的属性使用 `public/assets/home/workbench-{light,dark}.webp`。更新截图时无需改组件。用隔离配置与演示项目，只截应用窗口；核对终端、侧栏和状态栏里的账号、主机、路径与通知，并移除图片元数据。

1. 在亮色与深色主题下分别截取工作台窗口。建议两次截图使用相同的窗口尺寸、
   字号与工作内容，构图比例接近默认的 1200×760，页面不会因替换产生布局跳动。
2. 将截图放入 `website/public/assets/home/`，例如 `showcase-light.png` 与
   `showcase-dark.png`（构建时自动带上 `/lyrel` base，无需手写前缀）。
3. 在两个首页 MDX 中给 `<Home>` 传入 drop-in 属性（中文页 `locale="zh"`、
   英文页 `locale="en"`，其余相同）：

   ```mdx
   <Home
     locale="zh"
     showcaseLight="/assets/home/showcase-light.png"
     showcaseDark="/assets/home/showcase-dark.png"
     showcaseAlt="Lyrel 工作台截图"
   />
   ```

4. 截图比例不是 1200×760 时，同时传 `showcaseWidth` / `showcaseHeight`
   （保持两张图一致），避免宽高比失真。

英文页记得把 `showcaseAlt` 换成英文。替换后运行 `npm test`：校验器会检查
`img[src]` 在 base 下可解析、双语路由 1:1 与首页四栏目入口。

## 链接约定

组件内链一律经 `home-links.mjs` 的 `homeHref(locale, path)` 生成（自动加语言
前缀与 `/lyrel` base），不要在组件里硬编码 `/lyrel` 或 `/en`。指向尚未落地
页面的链接按内容契约暂用 GitHub 源码地址，由 #507 统一转回站内链接。
