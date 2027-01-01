import {
  cleanup,
  computed,
  effect,
  keymap,
  linkedSignal,
  openUrl,
  platform,
  Scroll,
  signal,
  Text,
  View,
  WebView,
  type InputRef,
  type JSX,
  type NativeComponentRef,
  type WebViewRef,
} from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type BrowserProfileDto, type HostApi } from "lyrel-native";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  Alert,
  Badge,
  Button,
  Empty,
  Field,
  Icon,
  IconButton,
  IDENTITY_COLOR_IDS,
  identityColor,
  identityColorLabel,
  identityTint,
  Input,
  Popover,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  Tooltip,
  type IconTone,
  type IdentityColorId,
} from "../ui";
import {
  createHostBrowserClient,
  extractScreenshotPayload,
  formatBrowserAutomationResponse,
  normalizeBrowserUrl,
  parseBrowserAutomationRequest,
  resolveBrowserPlatformMode,
  type BrowserClient,
  type BrowserShellShortcut,
} from "./api";
import { BrowserNativeView } from "./BrowserNativeView";
import {
  closeBrowserRemoteProxy,
  createBrowserProfile,
  ensureBrowserRemoteProxy,
  ensureBrowserTab,
  getBrowserProfileClearEpoch,
  getBrowserProfileColor,
  getBrowserProfileDisplayLabel,
  getBrowserProfiles,
  getBrowserProxyStatus,
  getBrowserTab,
  getBrowserTabs,
  pickNextBrowserProfileColor,
  refreshBrowserProfiles,
  refreshBrowserProxyStatus,
  setBrowserTabBlockedBanner,
  setBrowserTabCustomViewport,
  setBrowserTabPopupBanner,
  setBrowserTabProfile,
  setBrowserTabViewport,
  setBrowserTabZoom,
  setBrowserUrlDraft,
  updateBrowserTab,
} from "./store";
import {
  BROWSER_VIEWPORT_PRESETS,
  BROWSER_ZOOM_LEVELS,
  getBrowserViewportPreset,
  parseBrowserCustomDimension,
  resolveBrowserFeatureCapabilities,
  resolveBrowserViewportIcon,
  resolveViewportFrameDimensions,
  supportsBrowserNativeSurface,
  type BrowserZoomLevel,
} from "./viewport";

export interface BrowserFeatureCapabilities {
  nativeSurface: boolean;
  viewportPresets: boolean;
  screenshot: boolean;
  elementAnnotation: boolean;
  devtools: boolean;
}

export interface BrowserTabPaneProps {
  /** Stable Tab / DockArea panel identifier. */
  tabId: string;
  /** Optional owning client-side Host identifier. */
  hostId?: string;
  /** Optional owning Workspace identifier. */
  workspaceId?: string;
  /** Partition route key grouping profiles (defaults to `${hostId}:${workspaceId}` or `"default"`). */
  routeKey?: string;
  /** Initial URL shown in the browser Tab. */
  initialUrl?: string;
  /** Initial profile ID (`"default"` or named profile). */
  initialProfileId?: string;
  /** Whether the owning Host is remote and should expose SOCKS5 proxy status/controls. */
  isRemoteHost?: boolean;
  /** Optional injected client seam (defaults to `HostRuntime.getApi(hostId)`). */
  client?: BrowserClient;
  /** Optional injected availability check for Mobile `<WebView>` preview. */
  checkWebViewAvailable?: () => Promise<boolean>;
  /** Optional injected `openUrl` handler for Mobile/Web fallbacks. */
  openExternalUrl?: (url: string) => Promise<{ opened: boolean }>;
  /** Optional capability override (defaults to `resolveBrowserFeatureCapabilities(platform.os)`). */
  capabilities?: Partial<BrowserFeatureCapabilities>;
  /** Optional handler invoked when DevTools is enabled and triggered. */
  onOpenDevTools?: () => void;
  /** Optional handler invoked when element annotation is enabled and submitted. */
  onAnnotateElement?: (payload: { url: string; comment: string }) => void;
  /** Optional handler invoked when an in-app UI screenshot capture succeeds. */
  onScreenshotCaptured?: (payload: {
    url: string;
    dataBase64: string;
    mimeType: string;
  }) => void;
  /** Called when a new browser Tab should open (inheriting `profileId`). */
  onOpenNewTab?: (opts: { url: string; profileId: string }) => void;
  /** Called when a desktop shell shortcut is handled. */
  onShellShortcut?: (shortcut: BrowserShellShortcut) => void;
  /** Optional stable test identifier. */
  testID?: string;
}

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

function sanitizeBannerText(raw: string): string {
  return redactSecretsInMessage(raw.replace(/((?:https?|wss?):\/\/)[^/@\s]+@/gi, "$1***@"));
}

function identityIconTone(colorId: IdentityColorId): IconTone {
  return `identity-${colorId}` as IconTone;
}

const IMPLEMENTED_WEBVIEW_COMMANDS = [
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

interface AutomationPaneEntry {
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

function acquireAutomationCoordinator(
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
          .filter((t) => !workspaceId || t.workspaceId === workspaceId)
          .map((t, index) => ({
            browserId: t.tabId,
            workspaceId: t.workspaceId,
            url: t.url,
            title: t.url,
            isActive: index === 0,
            isLoading: t.loading,
            canGoBack: t.canGoBack,
            canGoForward: t.canGoForward,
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
            error: { code: "browser_tab_not_found", message: `No browser tab found for ID: ${browserId}` },
          });
          return;
        }
        if (width < 240 || width > 3840 || height < 240 || height > 3840) {
          sendCoordResponse(activeCoord, {
            requestId,
            ok: false,
            error: { code: "invalid_browser_arguments", message: "width and height must be 240..3840" },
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

function ProfileIdentityBadge(props: {
  color: IdentityColorId | null;
  size?: "sm" | "md";
}): JSX.Element {
  const dimClass = props.size === "md" ? "size-6 rounded-md" : "size-5 rounded-md";
  return (
    <View
      class={`${dimClass} shrink-0 items-center justify-center ${props.color ? "" : "bg-surface-2"}`}
      style={props.color ? { backgroundColor: identityTint(props.color) } : undefined}
    >
      <Icon
        name="user-round"
        size="xs"
        tone={props.color ? identityIconTone(props.color) : "muted-foreground"}
      />
    </View>
  );
}

/**
 * Cross-platform in-app browser **Tab**:
 * - **Desktop**: native `lyrel/browser-webview`, URL address bar (focus select-all,
 *   Enter navigation, scheme validation, loading indicator), Back/Forward/Reload,
 *   14 viewport presets + custom dimensions + zoom popover, colored multi-profile
 *   switcher `Popover`, shared remote SOCKS5 proxy status pill, capability-gated
 *   DevTools / Element Annotation / Screenshot controls, controlled OAuth popup &
 *   blocked-scheme banners, and `Cmd/Ctrl+T/L/R` shell shortcuts.
 * - **Mobile (`ios`/`android`)**: honest fallback with read-only NSH `<WebView>` preview
 *   (when `WebView.available()` resolves `true`) or system browser `openUrl` action.
 * - **Web**: honest fallback card offering `openUrl` in a new browser tab.
 */
export function BrowserTabPane(props: BrowserTabPaneProps): JSX.Element {
  const mode = resolveBrowserPlatformMode(platform.os);
  const hostId = props.hostId ?? "";
  const workspaceId = props.workspaceId ?? "";
  const routeKey = props.routeKey ?? (hostId && workspaceId ? `${hostId}:${workspaceId}` : "default");

  ensureBrowserTab({
    tabId: props.tabId,
    hostId,
    workspaceId,
    route: routeKey,
    profileId: props.initialProfileId ?? "default",
    url: props.initialUrl ?? "about:blank",
  });

  const externalOpenError = signal<string | null>(null);
  const externalOpening = signal(false);

  const tab = () => getBrowserTab(props.tabId);
  const currentUrl = () => tab()?.url ?? props.initialUrl ?? "about:blank";

  const handleOpenExternal = async (targetUrl: string) => {
    if (externalOpening()) return;
    const normalized = normalizeBrowserUrl(targetUrl);
    if (!normalized.ok || !isHttpUrl(normalized.url)) {
      externalOpenError.set(t("browser.fallback.invalidUrl"));
      return;
    }
    externalOpening.set(true);
    externalOpenError.set(null);
    try {
      const opener = props.openExternalUrl ?? openUrl;
      await opener(normalized.url);
    } catch (err) {
      externalOpenError.set(
        t("browser.fallback.openFailed", {
          error: redactSecretsInMessage(err instanceof Error ? err.message : String(err)),
        }),
      );
    } finally {
      externalOpening.set(false);
    }
  };

  if (mode === "web") {
    return (
      <View testID={props.testID ?? "browser-web-fallback"} class="flex-1 items-center justify-center p-6">
        <Surface variant="card" class="max-w-lg gap-4 p-6">
          <Empty
            icon="globe"
            title={t("browser.fallback.webHeading")}
            description={t("browser.fallback.webDesc")}
            action={
              <View class="items-center gap-2">
                {() =>
                  isHttpUrl(currentUrl()) ? (
                    <Text class="text-xs text-muted-foreground tabular-nums">{currentUrl()}</Text>
                  ) : null
                }
                <Button
                  testID="browser-web-open-url-btn"
                  variant="primary"
                  size="md"
                  loading={externalOpening()}
                  onPress={() => void handleOpenExternal(currentUrl())}
                >
                  {t("browser.fallback.openNewBrowserTab")}
                </Button>
                {() =>
                  externalOpenError() ? (
                    <Text class="text-xs text-destructive">{externalOpenError()}</Text>
                  ) : null
                }
              </View>
            }
          />
        </Surface>
      </View>
    );
  }

  if (mode === "mobile") {
    const webViewReady = signal<boolean | null>(null);

    effect(() => {
      let cancelled = false;
      const check = props.checkWebViewAvailable ?? (() => WebView.available());
      void check()
        .then((ok) => {
          if (!cancelled) webViewReady.set(Boolean(ok));
        })
        .catch(() => {
          if (!cancelled) webViewReady.set(false);
        });
      return () => {
        cancelled = true;
      };
    });

    return (
      <View testID={props.testID ?? "browser-mobile-fallback"} class="flex-1 gap-3 p-4">
        <Surface variant="card" class="gap-3 p-4">
          <View class="flex-row items-center gap-2">
            <Icon name="globe" size="md" tone="primary" />
            <Text role="header" class="text-base font-semibold text-foreground">
              {t("browser.fallback.mobileHeading")}
            </Text>
          </View>
          <Text class="text-sm text-muted-foreground">
            {() =>
              webViewReady() === true
                ? t("browser.fallback.mobileDesc")
                : t("browser.fallback.mobileUnavailableDesc")
            }
          </Text>
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground tabular-nums">
              {currentUrl()}
            </Text>
            <Button
              testID="browser-mobile-open-url-btn"
              variant="primary"
              size="md"
              loading={externalOpening()}
              onPress={() => void handleOpenExternal(currentUrl())}
            >
              {t("browser.fallback.openSystemBrowser")}
            </Button>
          </View>
          {() =>
            externalOpenError() ? (
              <Text class="text-xs text-destructive">{externalOpenError()}</Text>
            ) : null
          }
        </Surface>

        {() =>
          webViewReady() === true && isHttpUrl(currentUrl()) ? (
            <View
              testID="browser-mobile-webview-preview"
              class="min-h-60 flex-1 overflow-hidden rounded-(--radius) border border-border bg-card"
            >
              <WebView
                src={currentUrl()}
                class="flex-1"
              />
            </View>
          ) : null
        }
      </View>
    );
  }

  // ---------------------------------------------------------------------------
  // Desktop surface (Windows WebView2 native component + profiles + SOCKS5)
  // ---------------------------------------------------------------------------

  const baseCapabilities = resolveBrowserFeatureCapabilities(platform.os);
  const featureCapabilities: BrowserFeatureCapabilities = {
    nativeSurface: props.capabilities?.nativeSurface ?? baseCapabilities.nativeSurface,
    viewportPresets: props.capabilities?.viewportPresets ?? baseCapabilities.viewportPresets,
    screenshot: props.capabilities?.screenshot ?? baseCapabilities.screenshot,
    elementAnnotation: props.capabilities?.elementAnnotation ?? baseCapabilities.elementAnnotation,
    devtools: props.capabilities?.devtools ?? baseCapabilities.devtools,
  };

  if (mode !== "desktop" || !featureCapabilities.nativeSurface) {
    return (
      <View testID={props.testID ?? "browser-desktop-unavailable"} class="flex-1 items-center justify-center p-6">
        <Surface variant="card" class="max-w-lg gap-3 p-6">
          <Empty
            icon="globe"
            title={t("browser.fallback.desktopUnavailableHeading")}
            description={t("browser.fallback.desktopUnavailableDesc")}
          />
        </Surface>
      </View>
    );
  }

  let nativeRef: NativeComponentRef | null = null;
  let webViewRef: WebViewRef | null = null;
  let urlInputRef: InputRef | null = null;
  let disposed = false;
  const useWindowsNativeView = platform.os === "windows";
  const coldNav = createColdNavigationController();
  let coldKickTimer: ReturnType<typeof setTimeout> | null = null;
  const clearColdKickTimer = () => {
    if (coldKickTimer !== null) {
      clearTimeout(coldKickTimer);
      coldKickTimer = null;
    }
  };

  const storeUrlDraft = computed(() => getBrowserTab(props.tabId)?.urlDraft ?? "");
  const urlDraft = linkedSignal(() => storeUrlDraft());

  let ownedHandle: ReturnType<typeof createHostBrowserClient> | null = null;
  if (!props.client && hostId) {
    try {
      ownedHandle = createHostBrowserClient(hostId);
    } catch {
      ownedHandle = null;
    }
  }
  const resolvedClient = props.client ?? ownedHandle?.client ?? null;

  const profilePopoverOpen = signal(false);
  const viewportPopoverOpen = signal(false);
  const newProfileDraft = signal("");
  const newProfileColor = signal<IdentityColorId>(pickNextBrowserProfileColor(routeKey));
  const profileError = signal<string | null>(null);
  const customWidthDraft = signal("1280");
  const customHeightDraft = signal("800");
  const customViewportError = signal<string | null>(null);
  const proxyBusy = signal(false);
  const screenshotState = signal<"idle" | "pending" | "captured" | "failed">("idle");
  const annotateCardOpen = signal(false);
  const annotateComment = signal("");
  const annotateContext = signal<{ title?: string; element?: string } | null>(null);

  const loadDesktopState = () => {
    if (!resolvedClient) return;
    const res = refreshBrowserProfiles(resolvedClient, routeKey);
    if (!res.ok) {
      profileError.set(t("browser.profile.switchError", { error: res.error }));
    }
    if (hostId) {
      refreshBrowserProxyStatus(resolvedClient, hostId);
    }
  };

  loadDesktopState();

  cleanup(() => {
    disposed = true;
    clearColdKickTimer();
    ownedHandle?.dispose();
  });

  const profiles = (): BrowserProfileDto[] => {
    const list = getBrowserProfiles(routeKey);
    if (list.length > 0) return list;
    return [
      {
        route: routeKey,
        id: "default",
        label: t("browser.profile.defaultLabel"),
        isDefault: true,
        createdAtMs: 0,
        dataDir: "",
      },
    ];
  };

  const activeProfile = () => {
    const pid = tab()?.profileId ?? "default";
    return profiles().find((p) => p.id === pid);
  };

  const activeProfileId = () => tab()?.profileId ?? "default";
  const activeProfileLabel = () => {
    const p = activeProfile();
    if (p) {
      return getBrowserProfileDisplayLabel(routeKey, p, t("browser.profile.defaultLabel"));
    }
    return activeProfileId() === "default" ? t("browser.profile.defaultLabel") : activeProfileId();
  };
  const activeProfileColor = (): IdentityColorId | null =>
    getBrowserProfileColor(routeKey, activeProfileId());

  const activeViewportMode = () => tab()?.viewportMode ?? "responsive";
  const activeViewportPreset = () => getBrowserViewportPreset(tab()?.viewportId);
  const activeZoom = (): BrowserZoomLevel => tab()?.zoom ?? 1;
  const activeViewportLabel = () => {
    const tState = tab();
    if (tState?.viewportMode === "custom" && tState.customWidth && tState.customHeight) {
      return `${tState.customWidth}×${tState.customHeight}`;
    }
    return t(activeViewportPreset().labelKey as Parameters<typeof t>[0]);
  };
  const resolvedFrameDims = () => {
    const tState = tab();
    return resolveViewportFrameDimensions({
      viewportMode: activeViewportMode(),
      customWidth: tState?.customWidth,
      customHeight: tState?.customHeight,
      zoom: activeZoom(),
    });
  };
  const proxyStatus = () => (hostId ? getBrowserProxyStatus(hostId) : null);

  if (useWindowsNativeView && hostId && !props.client) {
    let releaseCoordinator: (() => void) | null = null;
    queueMicrotask(() => {
      if (disposed) return;
      try {
        releaseCoordinator = acquireAutomationCoordinator(hostId, workspaceId, {
          tabId: props.tabId,
          workspaceId,
          profileId: activeProfileId,
          dispatchNative: (command, args) => {
            if (!nativeRef) return false;
            try {
              nativeRef.command(command, args);
              return true;
            } catch {
              return false;
            }
          },
          openNewTab: (url) => {
            triggerNewTab(url);
            return `browser:${activeProfileId()}:${Date.now()}`;
          },
        });
      } catch {
        // Fail-open when HostApi is unavailable in headless/stubbed tests.
      }
    });
    cleanup(() => {
      releaseCoordinator?.();
      releaseCoordinator = null;
    });
  }

  const dispatchNavigateImmediate = (url: string) => {
    if (!useWindowsNativeView) {
      try {
        webViewRef?.load({ src: url });
      } catch {
        // Ignore command dispatch when WebView ref is unmounted (e.g. headless test).
      }
      return;
    }
    try {
      nativeRef?.command("navigate", {
        requestId: `ui-${Date.now()}`,
        browserId: props.tabId,
        url,
      });
    } catch {
      // Ignore command dispatch when native view is unmounted (e.g. headless test).
    }
  };

  const sendCommand = (name: string, args?: Record<string, unknown>) => {
    if (name === "navigate" && typeof args?.url === "string") {
      const targetTabId = props.tabId;
      const surfaceReady =
        Boolean(getBrowserTab(targetTabId)?.ready) &&
        (useWindowsNativeView ? Boolean(nativeRef) : Boolean(webViewRef));
      const decision = coldNav.queueOrSend(targetTabId, args.url, surfaceReady);
      if (decision.action === "queue") {
        return;
      }
      dispatchNavigateImmediate(decision.url);
      return;
    }
    if (!useWindowsNativeView) {
      try {
        switch (name) {
          case "back":
            webViewRef?.goBack();
            return;
          case "forward":
            webViewRef?.goForward();
            return;
          case "reload":
            webViewRef?.reload();
            return;
          case "stop":
            webViewRef?.stopLoading();
            return;
          default:
            return;
        }
      } catch {
        // Ignore command dispatch when WebView ref is unmounted (e.g. headless test).
      }
      return;
    }
    try {
      nativeRef?.command(name, {
        requestId: `ui-${Date.now()}`,
        ...(args ?? {}),
      });
    } catch {
      // Ignore command dispatch when native view is unmounted (e.g. headless test).
    }
  };

  const triggerScreenshot = () => {
    if (!featureCapabilities.screenshot || screenshotState() === "pending") return;
    screenshotState.set("pending");
    sendCommand("screenshot");
  };

  const triggerAnnotateContextCapture = () => {
    if (!useWindowsNativeView || !nativeRef) return;
    try {
      nativeRef.command("evaluate", {
        requestId: `ui-annotate-${Date.now()}`,
        browserId: props.tabId,
        script: `(function(){
          var el = document.activeElement;
          var info = null;
          if (el && el !== document.body && el !== document.documentElement) {
            var tag = el.tagName ? el.tagName.toLowerCase() : 'el';
            var id = el.id ? '#' + el.id : '';
            var txt = String(el.innerText || el.value || el.getAttribute('aria-label') || '').trim().slice(0, 80);
            info = tag + id + (txt ? ' "' + txt + '"' : '');
          }
          return JSON.stringify({ title: document.title || '', url: location.href || '', element: info });
        })()`,
      });
    } catch {
      // Ignore when WebView2 is not mounted (e.g. headless test).
    }
  };

  const focusUrlBar = () => {
    try {
      urlInputRef?.focus();
      const len = urlDraft().length;
      urlInputRef?.setSelection(0, len);
    } catch {
      // Ignore if input ref is not yet mounted.
    }
  };

  const selectAllUrlBar = () => {
    try {
      const len = urlDraft().length;
      if (len > 0) {
        urlInputRef?.setSelection(0, len);
      }
    } catch {
      // Ignore if selection API is unavailable.
    }
  };

  const triggerReloadOrStop = () => {
    if (tab()?.loading) {
      updateBrowserTab(props.tabId, { loading: false });
      sendCommand("stop");
      return;
    }
    updateBrowserTab(props.tabId, { loading: true, error: null });
    sendCommand("reload");
  };

  const triggerNewTab = (targetUrl = "about:blank") => {
    props.onOpenNewTab?.({ url: targetUrl, profileId: activeProfileId() });
  };

  const handleShellShortcut = (raw: string | undefined) => {
    if (raw === "newTab") {
      props.onShellShortcut?.("newTab");
      triggerNewTab("about:blank");
    } else if (raw === "focusAddressBar") {
      props.onShellShortcut?.("focusAddressBar");
      focusUrlBar();
    } else if (raw === "reload") {
      props.onShellShortcut?.("reload");
      triggerReloadOrStop();
    }
  };

  const unbindNewTab = keymap.bind("mod+t", () => handleShellShortcut("newTab"));
  const unbindFocusUrl = keymap.bind("mod+l", () => handleShellShortcut("focusAddressBar"));
  const unbindReload = keymap.bind("mod+r", () => handleShellShortcut("reload"));

  let lastClearKey = `${routeKey}\0${activeProfileId()}`;
  let lastClearEpoch = getBrowserProfileClearEpoch(routeKey, activeProfileId());
  effect(() => {
    const pid = activeProfileId();
    const key = `${routeKey}\0${pid}`;
    const epoch = getBrowserProfileClearEpoch(routeKey, pid);
    if (key !== lastClearKey) {
      lastClearKey = key;
      lastClearEpoch = epoch;
      return;
    }
    if (epoch > lastClearEpoch) {
      lastClearEpoch = epoch;
      sendCommand("clearProfileData");
    }
  });

  cleanup(() => {
    unbindNewTab();
    unbindFocusUrl();
    unbindReload();
  });

  const handleNavigateSubmit = () => {
    const raw = urlDraft();
    const parsed = normalizeBrowserUrl(raw);
    if (!parsed.ok) {
      setBrowserTabBlockedBanner(
        props.tabId,
        t("browser.banners.blockedScheme", {
          url: sanitizeBannerText(raw.trim() || "(empty)"),
        }),
      );
      return;
    }
    const nextDraft = parsed.url === "about:blank" ? "" : parsed.url;
    urlDraft.set(nextDraft);
    setBrowserTabBlockedBanner(props.tabId, null);
    updateBrowserTab(props.tabId, {
      url: parsed.url,
      urlDraft: nextDraft,
      loading: true,
      error: null,
    });
    sendCommand("navigate", { url: parsed.url });
  };

  const handleSelectProfile = (profileId: string) => {
    coldNav.onProfileReset(props.tabId);
    clearColdKickTimer();
    setBrowserTabProfile(props.tabId, profileId);
    profileError.set(null);
    profilePopoverOpen.set(false);
  };

  const handleCreateProfile = () => {
    if (!resolvedClient) return;
    const raw = newProfileDraft().trim();
    if (!raw) return;
    const res = createBrowserProfile(
      resolvedClient,
      routeKey,
      raw,
      raw,
      newProfileColor(),
    );
    if (!res.ok) {
      profileError.set(t("browser.profile.createError", { error: res.error }));
      return;
    }
    newProfileDraft.set("");
    newProfileColor.set(pickNextBrowserProfileColor(routeKey));
    profileError.set(null);
    setBrowserTabProfile(props.tabId, res.profile.id);
    profilePopoverOpen.set(false);
  };

  const handleApplyCustomViewport = () => {
    const width = parseBrowserCustomDimension(customWidthDraft());
    const height = parseBrowserCustomDimension(customHeightDraft());
    if (!width || !height) {
      customViewportError.set("240–3840 px");
      return;
    }
    customViewportError.set(null);
    setBrowserTabCustomViewport(props.tabId, width, height);
    viewportPopoverOpen.set(false);
  };

  const handleToggleProxy = async () => {
    if (!resolvedClient || !hostId || proxyBusy()) return;
    proxyBusy.set(true);
    try {
      if (proxyStatus()?.active) {
        await closeBrowserRemoteProxy(resolvedClient, hostId);
      } else {
        await ensureBrowserRemoteProxy(resolvedClient, hostId, activeProfileId());
      }
    } finally {
      if (!disposed) proxyBusy.set(false);
    }
  };

  return (
    <View testID={props.testID ?? "browser-tab-pane"} class="flex-1 bg-surface-0">
      {/* Secondary browser toolbar aligned with Paseo ChromeRow */}
      <View class="flex-row items-center gap-1.5 border-b border-border bg-surface-0 px-2 py-1.5" style={{ minHeight: 38 }}>
        <View class="shrink-0 flex-row items-center gap-0.5">
          <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.back")}</Tooltip>}>
            <IconButton
              testID="browser-back-btn"
              icon="arrow-left"
              size="sm"
              variant="ghost"
              disabled={!tab()?.canGoBack}
              accessibilityLabel={t("browser.toolbar.back")}
              onPress={() => sendCommand("back")}
            />
          </View>
          <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.forward")}</Tooltip>}>
            <IconButton
              testID="browser-forward-btn"
              icon="arrow-right"
              size="sm"
              variant="ghost"
              disabled={!tab()?.canGoForward}
              accessibilityLabel={t("browser.toolbar.forward")}
              onPress={() => sendCommand("forward")}
            />
          </View>
          <View
            tooltip={
              <Tooltip placement="bottom">
                {() => (tab()?.loading ? t("browser.banners.dismiss") : t("browser.toolbar.reload"))}
              </Tooltip>
            }
          >
            <IconButton
              testID="browser-reload-btn"
              icon={tab()?.loading ? "x" : "rotate-cw"}
              size="sm"
              variant="ghost"
              accessibilityLabel={tab()?.loading ? t("browser.toolbar.stopLoading") : t("browser.toolbar.reload")}
              onPress={triggerReloadOrStop}
            />
          </View>
        </View>

        {() => {
          const status = proxyStatus();
          if (!props.isRemoteHost && !status?.active) return null;
          if (status?.active && status.proxyUrl) {
            return (
              <Button
                testID="browser-proxy-pill"
                variant="ghost"
                size="sm"
                loading={proxyBusy()}
                accessibilityLabel={t("browser.proxy.disconnect")}
                onPress={() => void handleToggleProxy()}
              >
                <StatusPill size="sm" dot tone="success">
                  {t("browser.proxy.active", { url: status.proxyUrl })}
                </StatusPill>
              </Button>
            );
          }
          return (
            <Button
              testID="browser-proxy-pill"
              variant="ghost"
              size="sm"
              loading={proxyBusy()}
              accessibilityLabel={t("browser.proxy.connect")}
              onPress={() => void handleToggleProxy()}
            >
              <StatusPill size="sm" dot tone={status?.error ? "destructive" : "muted"}>
                {status?.error
                  ? t("browser.proxy.error", { error: status.error })
                  : t("browser.proxy.inactive")}
              </StatusPill>
            </Button>
          );
        }}

        {/* Address bar */}
        <View class="min-w-0 flex-1 flex-row items-center gap-1">
          <View class="min-w-0 flex-1 flex-row items-center gap-1.5 rounded-md border border-border bg-surface-1 px-1.5 focus-within:border-border-focus">
            <View class="min-w-0 flex-1">
              <Input
                ref={(node) => {
                  urlInputRef = node;
                }}
                testID="browser-url-input"
                size="sm"
                value={urlDraft()}
                placeholder={t("browser.toolbar.urlPlaceholder")}
                accessibilityLabel={t("browser.toolbar.urlLabel")}
                autoCapitalize="none"
                autoCorrect={false}
                returnKeyType="go"
                class="border-0 bg-transparent px-1 focus:ring-0"
                onFocus={selectAllUrlBar}
                onChange={({ value }) => {
                  urlDraft.set(value);
                  setBrowserUrlDraft(props.tabId, value);
                }}
                onSubmit={handleNavigateSubmit}
              />
            </View>
            {() =>
              tab()?.loading ? (
                <View testID="browser-url-loading" class="shrink-0 pr-1">
                  <Spinner size="sm" accessibilityLabel={t("ui.loading")} />
                </View>
              ) : null
            }
          </View>
          <Button
            testID="browser-go-btn"
            variant="outline"
            size="sm"
            onPress={handleNavigateSubmit}
          >
            {t("browser.toolbar.go")}
          </Button>
        </View>

        {/* Colored Profile Switcher */}
        <Popover
          open={profilePopoverOpen()}
          placement="bottom"
          align="end"
          offset={4}
          onOpenChange={({ open }) => {
            profilePopoverOpen.set(open);
            if (open) {
              newProfileColor.set(pickNextBrowserProfileColor(routeKey));
              loadDesktopState();
            }
          }}
          trigger={
            <Button
              testID="browser-profile-trigger"
              variant="outline"
              size="sm"
              hasPopup
              expanded={profilePopoverOpen()}
              accessibilityLabel={t("browser.profile.switcherLabel", {
                name: activeProfileLabel(),
              })}
            >
              <View class="flex-row items-center gap-1.5">
                {() => <ProfileIdentityBadge color={activeProfileColor()} size="sm" />}
                <Text class="max-w-24 truncate text-xs font-medium text-foreground">
                  {activeProfileLabel()}
                </Text>
                <Icon name="chevron-down" size="xs" tone="muted-foreground" />
              </View>
            </Button>
          }
        >
          <View testID="browser-profile-popover-content" class="w-72 gap-2.5">
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("browser.profile.heading")}
            </Text>

            <View class="gap-1">
              {() =>
                profiles().map((profile) => {
                  const selected = profile.id === activeProfileId();
                  const label = getBrowserProfileDisplayLabel(
                    routeKey,
                    profile,
                    t("browser.profile.defaultLabel"),
                  );
                  const color = profile.isDefault
                    ? null
                    : getBrowserProfileColor(routeKey, profile.id);
                  return (
                    <Button
                      testID={`browser-profile-option-${profile.id}`}
                      variant="ghost"
                      size="sm"
                      selected={selected}
                      onPress={() => handleSelectProfile(profile.id)}
                      class="w-full justify-between rounded-md px-2"
                    >
                      <View class="w-full flex-row items-center justify-between gap-2">
                        <View class="min-w-0 flex-1 flex-row items-center gap-2">
                          <ProfileIdentityBadge color={color} size="sm" />
                          <Text class="min-w-0 truncate text-xs font-medium text-foreground">
                            {label}
                          </Text>
                          {profile.isDefault ? (
                            <Badge size="sm" variant="secondary">
                              {t("browser.settings.defaultBadge")}
                            </Badge>
                          ) : null}
                        </View>
                        {selected ? <Icon name="check" size="sm" tone="primary" /> : null}
                      </View>
                    </Button>
                  );
                })
              }
            </View>

            <Separator />

            <Field
              label={t("browser.profile.createPlaceholder")}
              description={t("browser.profile.idHint")}
              error={profileError() ?? undefined}
            >
              <View class="gap-2">
                <View class="flex-row items-center gap-1.5">
                  <View class="min-w-0 flex-1">
                    <Input
                      testID="browser-profile-create-input"
                      size="sm"
                      value={newProfileDraft()}
                      placeholder={t("browser.profile.createPlaceholder")}
                      onChange={({ value }) => {
                        newProfileDraft.set(value);
                        if (profileError()) profileError.set(null);
                      }}
                      onSubmit={handleCreateProfile}
                    />
                  </View>
                  <IconButton
                    testID="browser-profile-create-btn"
                    icon="plus"
                    size="sm"
                    variant="primary"
                    accessibilityLabel={t("browser.profile.createAction")}
                    disabled={!newProfileDraft().trim()}
                    onPress={handleCreateProfile}
                  />
                </View>

                <View testID="browser-profile-color-swatches" class="flex-row flex-wrap items-center gap-1.5">
                  {IDENTITY_COLOR_IDS.map((colorId) => {
                    const isPicked = () => newProfileColor() === colorId;
                    return (
                      <Button
                        testID={`browser-profile-color-${colorId}`}
                        variant="ghost"
                        size="sm"
                        accessibilityLabel={identityColorLabel(colorId)}
                        accessibilityState={{ selected: isPicked() }}
                        class="size-6 min-h-0 rounded-full p-0"
                        onPress={() => newProfileColor.set(colorId)}
                      >
                        <View
                          class={`size-4 items-center justify-center rounded-full ${isPicked() ? "ring-2 ring-ring" : ""}`}
                          style={{ backgroundColor: identityColor(colorId) }}
                        >
                          {() =>
                            isPicked() ? (
                              <Icon name="check" size="xs" tone="primary-foreground" />
                            ) : null
                          }
                        </View>
                      </Button>
                    );
                  })}
                </View>
              </View>
            </Field>
          </View>
        </Popover>

        {/* Right toolbar controls: Viewport/Zoom + DevTools + Annotate + Screenshot + New Tab */}
        <View class="shrink-0 flex-row items-center gap-1">
          <Popover
            open={viewportPopoverOpen()}
            placement="bottom"
            align="end"
            offset={4}
            onOpenChange={({ open }) => viewportPopoverOpen.set(open)}
            trigger={
              <Button
                testID="browser-viewport-trigger"
                variant="outline"
                size="sm"
                hasPopup
                expanded={viewportPopoverOpen()}
                accessibilityLabel={t("browser.viewport.switcherLabel", {
                  name: activeViewportLabel(),
                })}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon
                    name={resolveBrowserViewportIcon(activeViewportMode())}
                    size="sm"
                    tone="muted-foreground"
                  />
                  <Text class="max-w-28 truncate text-xs font-medium text-foreground">
                    {activeViewportLabel()}
                  </Text>
                  {() =>
                    activeZoom() !== 1 ? (
                      <Badge size="sm" variant="secondary">
                        <Text class="text-[11px] tabular-nums">
                          {`${Math.round(activeZoom() * 100)}%`}
                        </Text>
                      </Badge>
                    ) : null
                  }
                  <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                </View>
              </Button>
            }
          >
            <View testID="browser-viewport-popover-content" class="w-80 gap-2">
              <View class="flex-row items-center justify-between gap-2 px-1">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("browser.viewport.heading")}
                </Text>
                <Text class="text-xs tabular-nums text-muted-foreground">
                  {() => `${Math.round(activeZoom() * 100)}%`}
                </Text>
              </View>

              <Scroll fadingEdgeLength={12} style={{ maxHeight: 240 }}>
                <View class="gap-0.5 pr-1">
                  {() =>
                    BROWSER_VIEWPORT_PRESETS.map((preset) => {
                      const selected =
                        activeViewportMode() !== "custom" && preset.id === activeViewportPreset().id;
                      const dimensions =
                        preset.width && preset.height
                          ? `${preset.width} × ${preset.height}`
                          : t("browser.viewport.responsiveDimensions");
                      return (
                        <Button
                          testID={`browser-viewport-option-${preset.id}`}
                          variant="ghost"
                          size="sm"
                          selected={selected}
                          onPress={() => {
                            setBrowserTabViewport(props.tabId, preset.id);
                            customViewportError.set(null);
                            viewportPopoverOpen.set(false);
                          }}
                          class="w-full justify-between rounded-md px-2"
                        >
                          <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                            <View class="min-w-0 flex-1 flex-row items-center gap-2">
                              <Icon
                                name={resolveBrowserViewportIcon(preset.id)}
                                size="sm"
                                tone={selected ? "primary" : "muted-foreground"}
                              />
                              <Text class="truncate text-xs text-foreground">
                                {t(preset.labelKey as Parameters<typeof t>[0])}
                              </Text>
                            </View>
                            <View class="shrink-0 flex-row items-center gap-1.5">
                              <Text class="text-xs tabular-nums text-muted-foreground">
                                {dimensions}
                              </Text>
                              {selected ? <Icon name="check" size="xs" tone="primary" /> : null}
                            </View>
                          </View>
                        </Button>
                      );
                    })
                  }
                </View>
              </Scroll>

              <Separator />

              {/* Custom dimensions */}
              <View class="gap-1.5 px-1">
                <Text class="text-xs font-medium text-muted-foreground">
                  {t("browser.viewport.custom")}
                </Text>
                <View class="flex-row items-center gap-1.5">
                  <View class="flex-1">
                    <Input
                      testID="browser-viewport-custom-width"
                      size="sm"
                      value={customWidthDraft()}
                      placeholder={t("browser.viewport.widthPlaceholder")}
                      accessibilityLabel={t("browser.viewport.customWidthLabel")}
                      onChange={({ value }) => {
                        customWidthDraft.set(value);
                        if (customViewportError()) customViewportError.set(null);
                      }}
                      onSubmit={handleApplyCustomViewport}
                    />
                  </View>
                  <Text class="text-xs text-muted-foreground">×</Text>
                  <View class="flex-1">
                    <Input
                      testID="browser-viewport-custom-height"
                      size="sm"
                      value={customHeightDraft()}
                      placeholder={t("browser.viewport.heightPlaceholder")}
                      accessibilityLabel={t("browser.viewport.customHeightLabel")}
                      onChange={({ value }) => {
                        customHeightDraft.set(value);
                        if (customViewportError()) customViewportError.set(null);
                      }}
                      onSubmit={handleApplyCustomViewport}
                    />
                  </View>
                  <Button
                    testID="browser-viewport-custom-apply"
                    variant="outline"
                    size="sm"
                    onPress={handleApplyCustomViewport}
                  >
                    {t("browser.viewport.applyCustom")}
                  </Button>
                </View>
                {() =>
                  customViewportError() ? (
                    <Text testID="browser-viewport-custom-error" class="text-xs text-destructive">
                      {customViewportError()}
                    </Text>
                  ) : null
                }
              </View>

              <Separator />

              {/* Zoom selector */}
              <View class="gap-1.5 px-1">
                <Text class="text-xs font-medium text-muted-foreground">
                  {t("browser.viewport.zoomLabel")}
                </Text>
                <View class="flex-row flex-wrap items-center gap-1">
                  {BROWSER_ZOOM_LEVELS.map((level) => {
                    const pct = Math.round(level * 100);
                    const active = () => activeZoom() === level;
                    return (
                      <Button
                        testID={`browser-viewport-zoom-${pct}`}
                        variant={active() ? "secondary" : "ghost"}
                        selected={active()}
                        size="sm"
                        onPress={() => setBrowserTabZoom(props.tabId, level)}
                      >
                        <Text class="text-xs tabular-nums">
                          {t("browser.viewport.zoomOption", { zoom: pct })}
                        </Text>
                      </Button>
                    );
                  })}
                </View>
              </View>
            </View>
          </Popover>

          <View
            tooltip={
              <Tooltip placement="bottom">
                {featureCapabilities.devtools
                  ? t("browser.toolbar.devtools")
                  : t("browser.toolbar.devtoolsUnavailable")}
              </Tooltip>
            }
          >
            <IconButton
              testID="browser-devtools-btn"
              icon="wrench"
              size="sm"
              variant="ghost"
              disabled={!featureCapabilities.devtools}
              accessibilityLabel={t("browser.toolbar.devtools")}
              onPress={() => {
                if (!featureCapabilities.devtools) return;
                props.onOpenDevTools?.();
                sendCommand("openDevTools");
              }}
            />
          </View>

          <View
            tooltip={
              <Tooltip placement="bottom">
                {featureCapabilities.elementAnnotation
                  ? t("browser.toolbar.annotate")
                  : t("browser.toolbar.annotateUnavailable")}
              </Tooltip>
            }
          >
            <IconButton
              testID="browser-annotate-btn"
              icon="mouse-pointer-2"
              size="sm"
              variant="ghost"
              selected={annotateCardOpen()}
              disabled={!featureCapabilities.elementAnnotation}
              accessibilityLabel={t("browser.toolbar.annotate")}
              onPress={() => {
                if (!featureCapabilities.elementAnnotation) return;
                const next = !annotateCardOpen();
                annotateCardOpen.set(next);
                if (next) {
                  annotateContext.set(null);
                  triggerAnnotateContextCapture();
                }
              }}
            />
          </View>

          {() =>
            featureCapabilities.screenshot ? (
              <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.screenshot")}</Tooltip>}>
                <Button
                  testID="browser-screenshot-btn"
                  variant="outline"
                  size="sm"
                  loading={screenshotState() === "pending"}
                  accessibilityLabel={t("browser.toolbar.screenshot")}
                  onPress={triggerScreenshot}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="camera" size="sm" tone="muted-foreground" />
                    <Text class="text-xs text-foreground">
                      {() =>
                        screenshotState() === "captured"
                          ? t("browser.toolbar.screenshotCaptured")
                          : screenshotState() === "failed"
                            ? t("browser.toolbar.screenshotFailed")
                            : t("browser.toolbar.screenshot")
                      }
                    </Text>
                  </View>
                </Button>
              </View>
            ) : null
          }

          <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.newTab")}</Tooltip>}>
            <IconButton
              testID="browser-new-tab-btn"
              icon="plus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("browser.toolbar.newTab")}
              onPress={() => triggerNewTab("about:blank")}
            />
          </View>
        </View>
      </View>

      {/* Banners */}
      {() => {
        const blocked = tab()?.blockedBanner;
        if (!blocked) return null;
        return (
          <View testID="browser-blocked-banner" class="border-b border-border px-2 py-1.5">
            <Alert
              variant="danger"
              density="xs"
              description={blocked}
              actions={
                <IconButton
                  testID="browser-blocked-dismiss-btn"
                  icon="x"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("browser.banners.dismiss")}
                  onPress={() => setBrowserTabBlockedBanner(props.tabId, null)}
                />
              }
            />
          </View>
        );
      }}

      {() => {
        const popup = tab()?.popupBanner;
        if (!popup) return null;
        return (
          <View testID="browser-popup-banner" class="border-b border-border px-2 py-1.5">
            <Alert
              variant="info"
              density="xs"
              description={popup}
              actions={
                <IconButton
                  testID="browser-popup-dismiss-btn"
                  icon="x"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("browser.banners.dismiss")}
                  onPress={() => setBrowserTabPopupBanner(props.tabId, null)}
                />
              }
            />
          </View>
        );
      }}

      {() => {
        const err = tab()?.error;
        if (!err) return null;
        return (
          <View testID="browser-error-banner" class="border-b border-border px-2 py-1.5">
            <Alert
              variant="danger"
              density="xs"
              description={t("browser.banners.loadError", { message: err })}
              dismissible
              onDismiss={() => updateBrowserTab(props.tabId, { error: null })}
            />
          </View>
        );
      }}

      {() =>
        annotateCardOpen() && featureCapabilities.elementAnnotation ? (
          <Surface
            testID="browser-annotate-card"
            variant="card"
            bordered
            class="mx-2 mt-2 gap-2 p-3"
          >
            <View class="flex-row items-center justify-between gap-2">
              <Text class="text-xs font-semibold text-foreground">
                {t("workspace.browser.annotate.title")}
              </Text>
              <IconButton
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("browser.banners.dismiss")}
                onPress={() => annotateCardOpen.set(false)}
              />
            </View>
            {() => {
              const ctx = annotateContext();
              const summaryParts = [ctx?.title, ctx?.element].filter(Boolean);
              if (summaryParts.length === 0) return null;
              return (
                <Text testID="browser-annotate-context" class="truncate text-xs text-muted-foreground">
                  {summaryParts.join(" · ")}
                </Text>
              );
            }}
            <Input
              testID="browser-annotate-input"
              size="sm"
              value={annotateComment()}
              placeholder={t("workspace.browser.annotate.placeholder")}
              onChange={({ value }) => annotateComment.set(value)}
              onSubmit={() => {
                const ctx = annotateContext();
                const userNote = annotateComment().trim();
                const contextLines = [
                  ctx?.title ? `title: ${ctx.title}` : null,
                  ctx?.element ? `element: ${ctx.element}` : null,
                  userNote || null,
                ].filter((line): line is string => Boolean(line));
                props.onAnnotateElement?.({
                  url: currentUrl(),
                  comment: contextLines.join("\n"),
                });
                annotateComment.set("");
                annotateContext.set(null);
                annotateCardOpen.set(false);
              }}
            />
            <View class="flex-row justify-end gap-1.5">
              <Button
                testID="browser-annotate-cancel"
                variant="ghost"
                size="sm"
                onPress={() => {
                  annotateComment.set("");
                  annotateContext.set(null);
                  annotateCardOpen.set(false);
                }}
              >
                {t("workspace.browser.annotate.cancel")}
              </Button>
              <Button
                testID="browser-annotate-submit"
                variant="primary"
                size="sm"
                onPress={() => {
                  const ctx = annotateContext();
                  const userNote = annotateComment().trim();
                  const contextLines = [
                    ctx?.title ? `title: ${ctx.title}` : null,
                    ctx?.element ? `element: ${ctx.element}` : null,
                    userNote || null,
                  ].filter((line): line is string => Boolean(line));
                  props.onAnnotateElement?.({
                    url: currentUrl(),
                    comment: contextLines.join("\n"),
                  });
                  annotateComment.set("");
                  annotateContext.set(null);
                  annotateCardOpen.set(false);
                }}
              >
                {t("workspace.browser.annotate.submit")}
              </Button>
            </View>
          </Surface>
        ) : null
      }

      {/* Native WebView surface (Windows WebView2 or macOS/Linux NSH WebView) */}
      <View class="min-h-0 flex-1 items-center justify-center overflow-hidden bg-surface-1 p-2">
        <View
          testID="browser-viewport-frame"
          class={`${activeViewportMode() === "responsive" ? "h-full w-full" : "max-h-full max-w-full"} min-h-0 overflow-hidden rounded-(--radius) border border-border bg-surface-0 shadow-lg`}
          style={(() => {
            const dims = resolvedFrameDims();
            return dims.width && dims.height
              ? { width: dims.width, height: dims.height }
              : undefined;
          })()}
        >
          {useWindowsNativeView ? (
            <BrowserNativeView
              ref={(node) => {
                nativeRef = node;
              }}
              testID="browser-native-webview"
              class="flex-1"
              profileId={activeProfileId()}
              partitionDir={activeProfile()?.dataDir || undefined}
              proxyPort={proxyStatus()?.active ? (proxyStatus()?.localPort ?? undefined) : undefined}
              url={currentUrl()}
              onReady={() => {
                const activeId = props.tabId;
                updateBrowserTab(activeId, { ready: true, error: null });
                const readyPlan = coldNav.onReady(activeId, currentUrl());
                if (readyPlan.flushUrl) {
                  updateBrowserTab(activeId, { loading: true, error: null });
                  dispatchNavigateImmediate(readyPlan.flushUrl);
                  return;
                }
                if (readyPlan.needsColdFallbackCheck) {
                  clearColdKickTimer();
                  coldKickTimer = setTimeout(() => {
                    coldKickTimer = null;
                    if (disposed || props.tabId !== activeId) return;
                    const latest = getBrowserTab(activeId);
                    if (!latest?.ready) return;
                    const kickUrl = coldNav.checkColdFallback(
                      activeId,
                      latest.url,
                      latest.loading,
                      Boolean(latest.error),
                    );
                    if (kickUrl) {
                      updateBrowserTab(activeId, { loading: true, error: null });
                      dispatchNavigateImmediate(kickUrl);
                    }
                  }, 60);
                }
              }}
              onNavigationStateChange={(event) => {
                clearColdKickTimer();
                const current = getBrowserTab(props.tabId);
                const { ignoreUrlChange } = coldNav.onNavigationEvent(
                  props.tabId,
                  event.url,
                  current?.url ?? "about:blank",
                );
                const urlChanged = Boolean(!ignoreUrlChange && event.url && event.url !== current?.url);
                const nextLoading =
                  typeof event.loading === "boolean"
                    ? event.loading
                    : event.ok !== undefined
                      ? false
                      : (current?.loading ?? false);
                const nextError =
                  typeof event.error === "string" && event.error.trim().length > 0
                    ? sanitizeBannerText(event.error)
                    : event.ok === true
                      ? null
                      : current?.error;
                updateBrowserTab(props.tabId, {
                  loading: nextLoading,
                  ...(nextError !== undefined ? { error: nextError } : {}),
                  ...(typeof event.canGoBack === "boolean" ? { canGoBack: event.canGoBack } : {}),
                  ...(typeof event.canGoForward === "boolean" ? { canGoForward: event.canGoForward } : {}),
                  ...(urlChanged && event.url
                    ? {
                        url: event.url,
                        urlDraft: event.url === "about:blank" ? "" : event.url,
                      }
                    : {}),
                });
              }}
              onOpenTab={(event) => {
                if (event.url) {
                  triggerNewTab(event.url);
                }
              }}
              onPopupOpened={(event) => {
                if (event.url) {
                  setBrowserTabPopupBanner(
                    props.tabId,
                    t("browser.banners.popupOpened", { url: sanitizeBannerText(event.url) }),
                  );
                }
              }}
              onBlockedNavigation={(event) => {
                clearColdKickTimer();
                coldNav.onBlocked(props.tabId);
                setBrowserTabBlockedBanner(
                  props.tabId,
                  t("browser.banners.blockedScheme", { url: sanitizeBannerText(event.url ?? "") }),
                );
              }}
              onShellShortcut={(event) => handleShellShortcut(event.shortcut)}
              onCommandResult={(event) => {
                if (event.command === "evaluate" && event.requestId?.startsWith("ui-annotate-")) {
                  if (event.ok) {
                    const rawRes =
                      event.result && typeof event.result === "object" && "result" in event.result
                        ? (event.result as { result?: unknown }).result
                        : event.result;
                    let parsed = rawRes;
                    if (typeof parsed === "string") {
                      try {
                        parsed = JSON.parse(parsed);
                      } catch {
                        parsed = null;
                      }
                    }
                    if (parsed && typeof parsed === "object") {
                      const obj = parsed as Record<string, unknown>;
                      const title = typeof obj.title === "string" && obj.title.trim() ? obj.title.trim() : undefined;
                      const element = typeof obj.element === "string" && obj.element.trim() ? obj.element.trim() : undefined;
                      if (title || element) {
                        annotateContext.set({ title, element });
                      }
                    }
                  }
                  return;
                }
                if (event.command === "screenshot" && event.requestId?.startsWith("ui-")) {
                  const extracted = event.ok ? extractScreenshotPayload(event.result) : null;
                  screenshotState.set(event.ok && extracted ? "captured" : "failed");
                  if (extracted && props.onScreenshotCaptured) {
                    props.onScreenshotCaptured({
                      url: currentUrl(),
                      dataBase64: extracted.dataBase64,
                      mimeType: extracted.mimeType,
                    });
                  }
                  return;
                }
                if (hostId && event.requestId && !event.requestId.startsWith("ui-")) {
                  const coord = automationCoordinators.get(`${hostId}\0${workspaceId}`);
                  if (coord) {
                    sendCoordResponse(coord, {
                      requestId: event.requestId,
                      ok: Boolean(event.ok),
                      result: event.result,
                      error: event.error,
                    });
                  }
                }
              }}
              onError={(event) => {
                updateBrowserTab(props.tabId, {
                  loading: false,
                  error: sanitizeBannerText(event.message ?? event.code ?? "unknown_error"),
                });
              }}
            />
          ) : (
            <WebView
              ref={(node) => {
                webViewRef = node;
              }}
              testID="browser-native-webview"
              class="flex-1"
              src={currentUrl() === "about:blank" ? undefined : currentUrl()}
              html={
                currentUrl() === "about:blank"
                  ? "<!doctype html><html><body></body></html>"
                  : undefined
              }
              desktop={{ allowsBackForwardNavigationGestures: true }}
              zoomable
              onLoadStart={(event) => {
                const current = getBrowserTab(props.tabId);
                coldNav.onNavigationEvent(props.tabId, event.url, current?.url ?? "about:blank");
                updateBrowserTab(props.tabId, {
                  ready: true,
                  loading: true,
                  error: null,
                  ...(typeof event.canGoBack === "boolean" ? { canGoBack: event.canGoBack } : {}),
                  ...(typeof event.canGoForward === "boolean"
                    ? { canGoForward: event.canGoForward }
                    : {}),
                });
              }}
              onLoad={(event) => {
                const activeId = props.tabId;
                const current = getBrowserTab(activeId);
                const { ignoreUrlChange } = coldNav.onNavigationEvent(
                  activeId,
                  event.url,
                  current?.url ?? "about:blank",
                );
                const urlChanged = Boolean(
                  !ignoreUrlChange &&
                    event.url &&
                    event.url !== "about:blank" &&
                    event.url !== current?.url,
                );
                updateBrowserTab(activeId, {
                  ready: true,
                  loading: false,
                  error: null,
                  ...(typeof event.canGoBack === "boolean" ? { canGoBack: event.canGoBack } : {}),
                  ...(typeof event.canGoForward === "boolean"
                    ? { canGoForward: event.canGoForward }
                    : {}),
                  ...(urlChanged && event.url
                    ? { url: event.url, urlDraft: event.url }
                    : {}),
                });
                const readyPlan = coldNav.onReady(activeId, currentUrl());
                if (readyPlan.flushUrl) {
                  updateBrowserTab(activeId, { loading: true, error: null });
                  dispatchNavigateImmediate(readyPlan.flushUrl);
                }
              }}
              onNavigationStateChange={(event) => {
                const current = getBrowserTab(props.tabId);
                const { ignoreUrlChange } = coldNav.onNavigationEvent(
                  props.tabId,
                  event.url,
                  current?.url ?? "about:blank",
                );
                const urlChanged = Boolean(!ignoreUrlChange && event.url && event.url !== current?.url);
                updateBrowserTab(props.tabId, {
                  loading: event.loading,
                  ...(typeof event.canGoBack === "boolean" ? { canGoBack: event.canGoBack } : {}),
                  ...(typeof event.canGoForward === "boolean"
                    ? { canGoForward: event.canGoForward }
                    : {}),
                  ...(urlChanged && event.url
                    ? {
                        url: event.url,
                        urlDraft: event.url === "about:blank" ? "" : event.url,
                      }
                    : {}),
                });
              }}
              onError={(event) => {
                updateBrowserTab(props.tabId, {
                  loading: false,
                  error: sanitizeBannerText(event.message ?? event.code ?? "unknown_error"),
                });
              }}
            />
          )}
        </View>
      </View>
    </View>
  );
}
