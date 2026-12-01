import { defineRouteMiddleware } from '@astrojs/starlight/route-data';

/**
 * Recompute prev/next pagination from the current topic sidebar.
 *
 * starlight-sidebar-topics swaps `starlightRoute.sidebar` to the current
 * topic's entries, but Starlight computes pagination from the full sidebar
 * before that swap, and the plugin's own first/last-page detection compares
 * base-prefixed hrefs against unprefixed page ids, so it never matches when
 * a `base` path is configured. This middleware runs after the topics
 * middleware and rebuilds pagination from the already topic-scoped sidebar,
 * so pagination never leaks into another section.
 */
export const onRequest = defineRouteMiddleware((context) => {
  const { starlightRoute } = context.locals;
  if (!starlightRoute.hasSidebar) return;
  if (starlightRoute.entry.data.pagination === false) return;

  /** @type {{ href: string; label: string; isCurrent: boolean }[]} */
  const links = [];
  const walk = (entries) => {
    for (const entry of entries) {
      if (entry.type === 'link') links.push(entry);
      else walk(entry.entries);
    }
  };
  walk(starlightRoute.sidebar);

  const index = links.findIndex((link) => link.isCurrent);
  const prev = index > 0 ? links[index - 1] : undefined;
  const next = index >= 0 && index < links.length - 1 ? links[index + 1] : undefined;
  starlightRoute.pagination.prev = prev ? { href: prev.href, label: prev.label } : undefined;
  starlightRoute.pagination.next = next ? { href: next.href, label: next.label } : undefined;
});
