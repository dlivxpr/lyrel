function isHttpUrl(url: string): boolean {
  return /^https?:\/\//i.test(url.trim());
}

export interface ColdNavigationController {
  queueOrSend(
    tabId: string,
    url: string,
    surfaceReady: boolean,
  ): { action: "queue" | "dispatch"; url: string };
  onReady(
    tabId: string,
    currentUrl: string,
  ): { flushUrl: string | null; needsColdFallbackCheck: boolean };
  checkColdFallback(
    tabId: string,
    currentUrl: string,
    loading: boolean,
    hasError: boolean,
  ): string | null;
  onNavigationEvent(
    tabId: string,
    eventUrl: string | undefined,
    currentTabUrl: string,
  ): { ignoreUrlChange: boolean };
  onBlocked(tabId: string): void;
  onProfileReset(tabId: string): void;
}

/**
 * Coordinates cold WebView2/WebView initialization navigation so pending or initial URLs
 * flush once when ready without double-loading, looping, or letting transient `about:blank`
 * startup events overwrite an `http(s)://` target URL.
 */
export function createColdNavigationController(): ColdNavigationController {
  const pendingByTab = new Map<string, string>();
  const observedByTab = new Map<string, string>();
  const dispatchedByTab = new Map<string, string>();

  return {
    queueOrSend(tabId, url, surfaceReady) {
      if (!surfaceReady) {
        pendingByTab.set(tabId, url);
        return { action: "queue", url };
      }
      pendingByTab.delete(tabId);
      dispatchedByTab.set(tabId, url);
      return { action: "dispatch", url };
    },
    onReady(tabId, currentUrl) {
      const queued = pendingByTab.get(tabId);
      if (queued) {
        pendingByTab.delete(tabId);
        if (observedByTab.get(tabId) !== queued && dispatchedByTab.get(tabId) !== queued) {
          dispatchedByTab.set(tabId, queued);
          return { flushUrl: queued, needsColdFallbackCheck: false };
        }
        return { flushUrl: null, needsColdFallbackCheck: false };
      }
      if (
        isHttpUrl(currentUrl) &&
        observedByTab.get(tabId) !== currentUrl &&
        dispatchedByTab.get(tabId) !== currentUrl
      ) {
        return { flushUrl: null, needsColdFallbackCheck: true };
      }
      return { flushUrl: null, needsColdFallbackCheck: false };
    },
    checkColdFallback(tabId, currentUrl, loading, hasError) {
      if (loading || hasError || !isHttpUrl(currentUrl)) {
        return null;
      }
      if (
        observedByTab.get(tabId) === currentUrl ||
        dispatchedByTab.get(tabId) === currentUrl
      ) {
        return null;
      }
      dispatchedByTab.set(tabId, currentUrl);
      return currentUrl;
    },
    onNavigationEvent(tabId, eventUrl, currentTabUrl) {
      const isTransientBlank = eventUrl === "about:blank" && isHttpUrl(currentTabUrl);
      if (!isTransientBlank && eventUrl && eventUrl !== "about:blank") {
        observedByTab.set(tabId, eventUrl);
        if (pendingByTab.get(tabId) === eventUrl) {
          pendingByTab.delete(tabId);
        }
      }
      return { ignoreUrlChange: isTransientBlank };
    },
    onBlocked(tabId) {
      pendingByTab.delete(tabId);
      dispatchedByTab.delete(tabId);
    },
    onProfileReset(tabId) {
      observedByTab.delete(tabId);
      dispatchedByTab.delete(tabId);
    },
  };
}
