// @ts-check
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { unified } from '@astrojs/markdown-remark';
import starlightSidebarTopics from 'starlight-sidebar-topics';
import {
  GUIDE_GROUPS,
  LEGACY_LINK_REDIRECTS,
  SECTIONS,
  SITE_BASE,
  SITE_ORIGIN,
} from './src/lib/site-structure.mjs';
import { rehypeLyrelLinks } from './src/plugins/rehype-lyrel-links.mjs';

const DOCS_DIR = path.join(path.dirname(fileURLToPath(import.meta.url)), 'src', 'content', 'docs');

/** True when src/content/docs/<dir> contains at least one Markdown page. */
function hasPages(/** @type {string} */ dir) {
  const abs = path.join(DOCS_DIR, dir);
  if (!fs.existsSync(abs)) return false;
  return fs.readdirSync(abs, { recursive: true }).some((entry) => /\.mdx?$/.test(String(entry)));
}

/** True when a locale-less route (e.g. "/developers/architecture") has a page. */
function routeExists(/** @type {string} */ route) {
  const rel = route.replace(/^\/+|\/+$/g, '');
  return ['.mdx', '.md', '/index.mdx', '/index.md'].some((suffix) =>
    fs.existsSync(path.join(DOCS_DIR, rel + suffix)),
  );
}

/**
 * Static redirect pages for legacy slugs. An entry activates automatically
 * once its target page exists, so content slices never edit this file.
 */
function buildRedirects() {
  /** @type {Record<string, string>} */
  const redirects = {};
  for (const { from, to } of LEGACY_LINK_REDIRECTS) {
    if (!routeExists(to)) continue;
    // Astro emits config-redirect targets verbatim (no base prefix), so the
    // destination must carry the deployment base itself; the static verifier
    // asserts the meta refresh stays under SITE_BASE.
    redirects[from] = `${SITE_BASE}${to}/`;
    redirects[`/en${from}`] = `${SITE_BASE}/en${to}/`;
  }
  return redirects;
}

const guideItems = [
  { slug: 'guide' },
  {
    label: '开始使用',
    translations: { en: 'Getting Started' },
    items: [{ slug: 'introduction' }, { autogenerate: { directory: 'getting-started' } }],
  },
  ...GUIDE_GROUPS.filter((group) => group.dir !== 'getting-started' && hasPages(group.dir)).map(
    (group) => ({
      label: group.label,
      translations: { en: group.en },
      items: [{ autogenerate: { directory: group.dir } }],
    }),
  ),
];

const topics = SECTIONS.map((section) => ({
  id: section.id,
  label: { 'zh-CN': section.label, en: section.en },
  link: `/${section.dir}/`,
  icon: section.icon,
  items: section.id === 'guide' ? guideItems : [{ autogenerate: { directory: section.dir } }],
}));

/** Local plugin: keep prev/next pagination inside the current topic. */
const topicPaginationPlugin = /** @type {import('@astrojs/starlight/types').StarlightPlugin} */ ({
  name: 'lyrel-topic-pagination',
  hooks: {
    'config:setup'({ addRouteMiddleware }) {
      addRouteMiddleware({
        entrypoint: path.join(
          path.dirname(fileURLToPath(import.meta.url)),
          'src',
          'plugins',
          'starlight-topic-pagination.mjs',
        ),
        order: 'post',
      });
    },
  },
});

export default defineConfig({
  site: SITE_ORIGIN,
  base: SITE_BASE,
  redirects: buildRedirects(),
  markdown: {
    processor: unified({ rehypePlugins: [rehypeLyrelLinks] }),
  },
  integrations: [
    starlight({
      title: 'lyrel',
      description: '终端工作台：会话常驻、远程开发、原生支持 agent。',
      defaultLocale: 'root',
      locales: {
        root: { label: '简体中文', lang: 'zh-CN' },
        en: { label: 'English', lang: 'en' },
      },
      favicon: '/favicon.ico',
      logo: {
        light: './src/assets/lyrel-mark-light.svg',
        dark: './src/assets/lyrel-mark-dark.svg',
        alt: 'lyrel',
      },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/dlivxpr/lyrel' }],
      customCss: ['./src/styles/custom.css'],
      components: {
        // Homepage hero (#500): only pages with `hero` frontmatter render it,
        // which is just the two homepages; docs pages keep the default.
        Hero: './src/components/home/Hero.astro',
      },
      plugins: [starlightSidebarTopics(topics), topicPaginationPlugin],
    }),
  ],
});
