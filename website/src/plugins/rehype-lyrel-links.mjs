import { LEGACY_LINK_REDIRECTS, SITE_BASE } from '../lib/site-structure.mjs';

const redirectMap = new Map(LEGACY_LINK_REDIRECTS.map((entry) => [entry.from, entry.to]));

function splitHref(href) {
  const match = /^([^?#]*)([?#][\s\S]*)?$/.exec(href);
  return { path: match[1], suffix: match[2] ?? '' };
}

function stripTrailingSlash(path) {
  return path.length > 1 && path.endsWith('/') ? path.slice(0, -1) : path;
}

/**
 * Rewrite a root-relative site href so it works under the deployment base
 * path. Legacy (Mintlify) slugs are mapped to their current canonical route
 * first. External, protocol-relative, fragment-only and already-prefixed
 * hrefs are returned unchanged.
 */
export function resolveSiteHref(href) {
  if (typeof href !== 'string' || !href.startsWith('/') || href.startsWith('//')) return href;
  const { path, suffix } = splitHref(href);
  if (path === SITE_BASE || path.startsWith(`${SITE_BASE}/`)) return href;
  const mapped = redirectMap.get(stripTrailingSlash(path)) ?? path;
  const prefixed = mapped === '/' ? `${SITE_BASE}/` : `${SITE_BASE}${mapped}`;
  return prefixed + suffix;
}

const SRC_TAGS = new Set(['img', 'source', 'video', 'audio', 'embed', 'track']);

function visit(node) {
  if (node.type === 'element' && node.properties) {
    if (node.tagName === 'a' && typeof node.properties.href === 'string') {
      node.properties.href = resolveSiteHref(node.properties.href);
    }
    if (SRC_TAGS.has(node.tagName) && typeof node.properties.src === 'string') {
      node.properties.src = resolveSiteHref(node.properties.src);
    }
  }
  if (node.children) {
    for (const child of node.children) visit(child);
  }
}

/**
 * Rehype plugin: make every root-relative link and asset reference in
 * Markdown/MDX content base-aware, and map legacy Mintlify slugs to their
 * current routes. Content authors write root-relative paths without the
 * base (e.g. `/getting-started/installation/`); the build prefixes
 * `/lyrel` exactly once.
 */
export function rehypeLyrelLinks() {
  return (tree) => {
    visit(tree);
  };
}
