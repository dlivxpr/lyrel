import { HostRuntime, type HostApi } from "lyrel-native";
import {
  formatBrowserAutomationResponse,
  normalizeBrowserUrl,
  parseBrowserAutomationRequest,
} from "./api";
import {
  getBrowserTab,
  getBrowserTabs,
  setBrowserTabCustomViewport,
} from "./store";

export const IMPLEMENTED_WEBVIEW_COMMANDS = [
  "list_tabs",
  "new_tab",
  "snapshot",
  "click",
  "fill",
  "wait",
  "type",
  "keypress",
  "navigate",
  "back",
  "forward",
  "reload",
  "screenshot",
  "select",
  "hover",
  "logs",
  "evaluate",
  "scroll",
  "resize",
];

export interface AutomationPaneEntry {
  tabId: string;
  workspaceId: string;
  profileId: () => string;
  dispatchNative: (command: string, args: Record<string, unknown>) => boolean;
  openNewTab: (url: string) => string;
}

interface AutomationHostCoordinator {
  api: HostApi;
  subId: string | null;
  unsub: (() => void) | null;
  panes: Map<string, AutomationPaneEntry>;
  handledRequests: Set<string>;
}

const automationCoordinators = new Map<string, AutomationHostCoordinator>();

function recordHandledRequest(coord: AutomationHostCoordinator, requestId: string): boolean {
  if (coord.handledRequests.has(requestId)) {
    return false;
  }
  coord.handledRequests.add(requestId);
  if (coord.handledRequests.size > 256) {
    const oldest = coord.handledRequests.values().next().value;
    if (oldest) coord.handledRequests.delete(oldest);
  }
  return true;
}

function sendCoordResponse(
  coord: AutomationHostCoordinator,
  input: Parameters<typeof formatBrowserAutomationResponse>[0],
): void {
  try {
    coord.api.sendBrowserAutomationResponse(formatBrowserAutomationResponse(input));
  } catch {
    // Ignore disconnected response channel.
  }
}

export function forwardAutomationCommandResult(
  hostId: string,
  workspaceId: string,
  input: Parameters<typeof formatBrowserAutomationResponse>[0],
): void {
  const coord = automationCoordinators.get(`${hostId}\0${workspaceId}`);
  if (coord) {
    sendCoordResponse(coord, input);
  }
}

export function acquireAutomationCoordinator(
  hostId: string,
  workspaceId: string,
  pane: AutomationPaneEntry,
): () => void {
  const key = `${hostId}\0${workspaceId}`;
  let coord = automationCoordinators.get(key);
  if (!coord) {
    const api = HostRuntime.getApi(hostId);
    coord = {
      api,
      subId: null,
      unsub: null,
      panes: new Map(),
      handledRequests: new Set(),
    };
    automationCoordinators.set(key, coord);
    const activeCoord = coord;

    void api
      .registerBrowserHost(
        "desktop_webview",
        "Lyrel Desktop Browser",
        pane.tabId,
        "main",
        workspaceId || null,
        IMPLEMENTED_WEBVIEW_COMMANDS,
      )
      .then((res) => {
        if (automationCoordinators.get(key) !== activeCoord) {
          if (res?.subscriptionId) {
            void api.unregisterBrowserHost(res.subscriptionId).catch(() => {});
          }
          return;
        }
        activeCoord.subId = res?.subscriptionId ?? null;
      })
      .catch(() => {});

    activeCoord.unsub = api.onBrowserAutomationRequest((evt) => {
      const parsed = parseBrowserAutomationRequest(evt);
      if (!parsed || !recordHandledRequest(activeCoord, parsed.requestId)) {
        return;
      }
      const { requestId, command, args } = parsed;
      if (!IMPLEMENTED_WEBVIEW_COMMANDS.includes(command)) {
        sendCoordResponse(activeCoord, {
          requestId,
          ok: false,
          error: {
            code: "browser_command_not_supported",
            message: `Unsupported WebView command: ${command}`,
          },
        });
        return;
      }

      if (command === "list_tabs") {
        const tabs = getBrowserTabs()
          .filter((tab) => !workspaceId || tab.workspaceId === workspaceId)
          .map((tab, index) => ({
            browserId: tab.tabId,
            workspaceId: tab.workspaceId,
            url: tab.url,
            title: tab.url,
            isActive: index === 0,
            isLoading: tab.loading,
            canGoBack: tab.canGoBack,
            canGoForward: tab.canGoForward,
          }));
        sendCoordResponse(activeCoord, {
          requestId,
          ok: true,
          result: { command: "list_tabs", tabs },
        });
        return;
      }

      if (command === "new_tab") {
        const rawUrl = typeof args.url === "string" ? args.url : "about:blank";
        const normalized = normalizeBrowserUrl(rawUrl);
        if (!normalized.ok) {
          sendCoordResponse(activeCoord, {
            requestId,
            ok: false,
            error: { code: "invalid_browser_url", message: "URL must use http or https" },
          });
          return;
        }
        const firstPane = activeCoord.panes.values().next().value;
        const newTabId = firstPane ? firstPane.openNewTab(normalized.url) : `browser:${Date.now()}`;
        sendCoordResponse(activeCoord, {
          requestId,
          ok: true,
          result: {
            command: "new_tab",
            browserId: newTabId,
            workspaceId,
            url: normalized.url,
          },
        });
        return;
      }

      const browserId = typeof args.browserId === "string" ? args.browserId.trim() : "";
      if (command === "resize") {
        const width = typeof args.width === "number" ? Math.round(args.width) : 0;
        const height = typeof args.height === "number" ? Math.round(args.height) : 0;
        if (!browserId || !getBrowserTab(browserId)) {
          sendCoordResponse(activeCoord, {
            requestId,
            ok: false,
            error: {
              code: "browser_tab_not_found",
              message: `No browser tab found for ID: ${browserId}`,
            },
          });
          return;
        }
        if (width < 240 || width > 3840 || height < 240 || height > 3840) {
          sendCoordResponse(activeCoord, {
            requestId,
            ok: false,
            error: {
              code: "invalid_browser_arguments",
              message: "width and height must be 240..3840",
            },
          });
          return;
        }
        setBrowserTabCustomViewport(browserId, width, height);
        sendCoordResponse(activeCoord, {
          requestId,
          ok: true,
          result: { command: "resize", browserId, width, height },
        });
        return;
      }

      const targetPane = activeCoord.panes.get(browserId);
      if (!targetPane) {
        sendCoordResponse(activeCoord, {
          requestId,
          ok: false,
          error: {
            code: "browser_tab_not_found",
            message: `No active WebView tab found for ID: ${browserId}`,
          },
        });
        return;
      }

      const ok = targetPane.dispatchNative(command, {
        requestId,
        ...args,
      });
      if (!ok) {
        sendCoordResponse(activeCoord, {
          requestId,
          ok: false,
          error: {
            code: "browser_tab_not_ready",
            message: `WebView surface is not ready for tab: ${browserId}`,
          },
        });
      }
    });
  }

  coord.panes.set(pane.tabId, pane);

  return () => {
    const current = automationCoordinators.get(key);
    if (!current) return;
    current.panes.delete(pane.tabId);
    if (current.panes.size === 0) {
      automationCoordinators.delete(key);
      current.unsub?.();
      current.unsub = null;
      if (current.subId) {
        void current.api.unregisterBrowserHost(current.subId).catch(() => {});
      }
      current.api.dispose();
    }
  };
}
