import { siteUrl } from '../../lib/site-structure.mjs';

/**
 * Base-aware href for homepage components. `path` is a locale-less,
 * root-relative site path ("/guide/"); the locale prefix and the
 * deployment base are applied here so components never hardcode them.
 */
export function homeHref(locale, path) {
  const prefix = locale === 'en' ? '/en' : '';
  return siteUrl(`${prefix}${path}`);
}
