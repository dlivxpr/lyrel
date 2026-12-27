import { signal, UrlScheme } from "nsh";
import { isAvailable as desktopAvailable } from "nsh/desktop";
import {
  formatRoutePath,
  parseDeepLink,
  parseRoute,
  routesEqual,
  type AppRoute,
} from "./routes";

export interface NavigateOptions {
  /** History strategy used when syncing Web URL (`"push"` creates a back entry, `"replace"` overwrites). */
  history?: "push" | "replace";
  /** Skip updating `UrlScheme` (used internally when applying an inbound URL event). */
  skipUrlSync?: boolean;
}

const currentRouteSignal = signal<AppRoute>({ kind: "home" });
let syncingFromUrl = false;

/** Returns whether native multi-window desktop APIs are available (strictly narrower than `platform.desktop`). */
export function isMultiWindowSupported(): boolean {
  return desktopAvailable;
}

/** Reactive accessor for the active primary route. */
export function currentRoute(): AppRoute {
  return currentRouteSignal();
}

/** Navigates the active primary route and optionally syncs browser/app URL via `UrlScheme`. */
export function navigate(route: AppRoute, options?: NavigateOptions): void {
  const prev = currentRouteSignal();
  if (!routesEqual(prev, route)) {
    currentRouteSignal.set(route);
  }
  if (!options?.skipUrlSync && !syncingFromUrl) {
    const path = formatRoutePath(route);
    try {
      UrlScheme.setUrl(path, { history: options?.history ?? "push" });
    } catch {
      // Ignore UrlScheme errors in unsupported environments.
    }
  }
}

/** Resolves an inbound URL string from `UrlScheme.url()`, `"open"`, or `"change"`. */
export function parseIncomingUrl(rawUrl: string | null | undefined): AppRoute | null {
  if (!rawUrl) return null;
  const deep = parseDeepLink(rawUrl);
  if (deep) return deep;
  return parseRoute(rawUrl);
}

/**
 * Installs bidirectional `UrlScheme` synchronization for both Web browser history
 * (`"change"`) and native deep links (`"open"`). Returns a cleanup callback.
 */
export function installRouterUrlSync(onDeepLink?: (route: AppRoute) => void): () => void {
  const initial = parseIncomingUrl(UrlScheme.url());
  if (initial) {
    syncingFromUrl = true;
    try {
      navigate(initial, { skipUrlSync: true });
    } finally {
      syncingFromUrl = false;
    }
  }

  const stopOpen = UrlScheme.on("open", ({ url }) => {
    const parsed = parseIncomingUrl(url);
    if (!parsed) return;
    syncingFromUrl = true;
    try {
      if (onDeepLink) {
        onDeepLink(parsed);
      } else {
        navigate(parsed, { skipUrlSync: true });
      }
    } finally {
      syncingFromUrl = false;
    }
  });

  const stopChange = UrlScheme.on("change", ({ url }) => {
    const parsed = parseIncomingUrl(url);
    if (!parsed) return;
    syncingFromUrl = true;
    try {
      navigate(parsed, { skipUrlSync: true });
    } finally {
      syncingFromUrl = false;
    }
  });

  return () => {
    stopOpen();
    stopChange();
  };
}
