# 首页组件（#500）

双语首页由 `Home.astro` 组合，`src/content/docs/index.mdx`（中文）与
`src/content/docs/en/index.mdx`（英文）只传入 `locale`，文案与结构完全同源，
保证双语 1:1。样式集中在 `src/styles/home.css`（`lh-` 前缀），颜色只取
`src/styles/custom.css` 的纸墨 token，亮暗主题自动切换。

## 用真实截图替换首屏 showcase

首屏默认渲染结构示意图 `public/assets/home/showcase-light.svg` 与
`showcase-dark.svg`（同一几何、亮暗两套配色）。替换为真实桌面截图**不需要改动
任何组件代码**，只改两个首页 MDX 的属性：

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
