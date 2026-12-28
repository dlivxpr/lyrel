import { platform, signal, UrlScheme } from "nsh";
import { isAvailable as desktopAvailable } from "nsh/desktop";
import {
  evaluateExternalUrl,
  recordPendingExternalAction,
  type ExternalProtocolDecision,
} from "./external_protocol_policy";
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
export function installRouterUrlSync(
  onDeepLink?: (route: AppRoute) => void,
  onExternalDecision?: (decision: ExternalProtocolDecision) => void,
): () => void {
  const dispatchExternal = (rawUrl: string | null | undefined, isInitial: boolean) => {
    if (!rawUrl || !rawUrl.trim()) return;
    if (
      platform.os === "web" &&
      (rawUrl.startsWith("http://") || rawUrl.startsWith("https://") || rawUrl.startsWith("/"))
    ) {
      const parsed = parseIncomingUrl(rawUrl);
      if (parsed) {
        syncingFromUrl = true;
        try {
          navigate(parsed, { skipUrlSync: true });
        } finally {
          syncingFromUrl = false;
        }
      }
      return;
    }
    const decision = evaluateExternalUrl(rawUrl);
    if (!decision.allowed) {
      onExternalDecision?.(decision);
      return;
    }
    syncingFromUrl = true;
    try {
      if (decision.action.kind === "navigate") {
        if (!isInitial && onDeepLink) {
          onDeepLink(decision.action.route);
        } else {
          navigate(decision.action.route, { skipUrlSync: true });
        }
      } else if (onExternalDecision) {
        onExternalDecision(decision);
      } else {
        recordPendingExternalAction(decision.action);
        if (decision.action.kind === "pair-invite") {
          const target: AppRoute = { kind: "settings", section: "devices" };
          if (onDeepLink) {
            onDeepLink(target);
          } else {
            navigate(target, { skipUrlSync: true });
          }
        }
      }
    } finally {
      syncingFromUrl = false;
    }
  };

  dispatchExternal(UrlScheme.url(), true);

  const stopOpen = UrlScheme.on("open", ({ url }) => {
    dispatchExternal(url, false);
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
