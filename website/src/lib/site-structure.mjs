// Single source of truth for the public Lyrel documentation site structure.
//
// Consumers:
//   - astro.config.mjs        (sidebar topics, legacy redirects)
//   - src/plugins/rehype-lyrel-links.mjs (base-aware link rewriting)
//   - scripts/verify-build.mjs (static-output verification)
//
// Content contributors only add files under src/content/docs/ (Chinese) and
// src/content/docs/en/ (English). New pages are picked up automatically by
// the fixed directory -> group mapping below; this file is not edited per
// content slice.

export const SITE_ORIGIN = 'https://dlivxpr.github.io';
export const SITE_BASE = '/lyrel';

/**
 * Base-aware URL helper for Astro components and config.
 * Accepts a locale-less, root-relative site path ("/guide/", "/assets/x.png")
 * and returns it prefixed with the deployment base.
 */
export function siteUrl(path = '/') {
  if (path === SITE_BASE || path.startsWith(`${SITE_BASE}/`)) return path;
  if (!path.startsWith('/')) return path;
  return path === '/' ? `${SITE_BASE}/` : `${SITE_BASE}${path}`;
}

/** Absolute URL on the deployed origin, including the base path. */
export function absoluteUrl(path = '/') {
  return `${SITE_ORIGIN}${siteUrl(path)}`;
}

/**
 * Top-level sections (sidebar topics). `dir` is the directory under
 * src/content/docs/ holding the section landing page (index.mdx).
 * `prefixes` lists the locale-less route prefixes owned by the section and
 * is used by the verifier to assert per-section sidebar isolation.
 */
export const SECTIONS = [
  {
    id: 'guide',
    dir: 'guide',
    icon: 'open-book',
    label: '使用指南',
    en: 'Guide',
    prefixes: ['guide', 'introduction', 'getting-started', 'window', 'terminal', 'agents', 'remote', 'git', 'customization'],
  },
  {
    id: 'cli',
    dir: 'cli',
    icon: 'terminal',
    label: 'CLI',
    en: 'CLI',
    prefixes: ['cli'],
  },
  {
    id: 'reference',
    dir: 'reference',
    icon: 'information',
    label: '参考',
    en: 'Reference',
    prefixes: ['reference'],
  },
  {
    id: 'developers',
    dir: 'developers',
    icon: 'puzzle',
    label: '开发者',
    en: 'Developers',
    prefixes: ['developers'],
  },
];

/**
 * Fixed directory -> group mapping inside the Guide section, in sidebar
 * order. Pages added under these directories appear in the sidebar
 * automatically (autogenerate); a group is only rendered once its directory
 * contains at least one page.
 */
export const GUIDE_GROUPS = [
  { dir: 'getting-started', label: '开始使用', en: 'Getting Started' },
  { dir: 'window', label: '窗口', en: 'Window' },
  { dir: 'terminal', label: '终端', en: 'Terminal' },
  { dir: 'agents', label: '编程 agent', en: 'Coding Agents' },
  { dir: 'remote', label: '远程开发', en: 'Remote Development' },
  { dir: 'git', label: 'Git', en: 'Git' },
  { dir: 'customization', label: '个性化设置', en: 'Customization' },
];

/**
 * Legacy (Mintlify) routes that moved. In-content links are rewritten by the
 * rehype plugin; Astro emits a static redirect page once the target page
 * exists in src/content/docs/, so entries activate automatically when the
 * owning content slice lands.
 */
export const LEGACY_LINK_REDIRECTS = [
  { from: '/window/command-palette', to: '/window/search-everywhere' },
  { from: '/reference/architecture', to: '/developers/architecture' },
];

/**
 * Route prefixes (locale-less) that must never appear on the public site.
 * They map to internal engineering documents kept in the repository's docs/
 * directory (ADRs, research notes, CI plans, internal baselines).
 */
export const INTERNAL_ROUTE_PREFIXES = [
  'adr',
  'research',
  'ci-optimization',
  'agents/domain',
  'agents/issue-tracker',
  'agents/triage-labels',
  'design-system',
  'workbench-ui',
  'brand',
  'logo',
  'images',
  'getting-started/assets',
];
