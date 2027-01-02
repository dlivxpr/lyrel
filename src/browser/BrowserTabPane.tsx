import {
  cleanup,
  computed,
  effect,
  keymap,
  linkedSignal,
  openUrl,
  platform,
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
import type { BrowserProfileDto } from "lyrel-native";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  Alert,
  Button,
  IconButton,
  Input,
  Surface,
  type IdentityColorId,
} from "../ui";
import {
  createHostBrowserClient,
  extractScreenshotPayload,
  normalizeBrowserUrl,
  resolveBrowserPlatformMode,
  type BrowserClient,
  type BrowserShellShortcut,
} from "./api";
import {
  acquireAutomationCoordinator,
  forwardAutomationCommandResult,
} from "./automation_coordinator";
import { BrowserNativeView } from "./BrowserNativeView";
import { BrowserProfilePopover } from "./BrowserProfilePopover";
import { BrowserToolbar } from "./BrowserToolbar";
import { BrowserUnsupportedCard } from "./BrowserUnsupportedCard";
import { BrowserViewportPopover } from "./BrowserViewportPopover";
import { createColdNavigationController } from "./cold_navigation";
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
  getBrowserViewportPreset,
  parseBrowserCustomDimension,
  resolveBrowserFeatureCapabilities,
  resolveViewportFrameDimensions,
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

function sanitizeBannerText(raw: string): string {
  return redactSecretsInMessage(raw.replace(/((?:https?|wss?):\/\/)[^/@\s]+@/gi, "$1***@"));
}

export {
  createColdNavigationController,
  type ColdNavigationController,
} from "./cold_navigation";

/**
 * Cross-platform in-app browser **Tab**.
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
      <BrowserUnsupportedCard
        mode="web"
        currentUrl={currentUrl()}
        externalOpening={externalOpening()}
        externalOpenError={externalOpenError()}
        onOpenExternal={(url) => void handleOpenExternal(url)}
        testID={props.testID}
      />
    );
  }

  if (mode === "mobile") {
    return (
      <BrowserUnsupportedCard
        mode="mobile"
        currentUrl={currentUrl()}
        externalOpening={externalOpening()}
        externalOpenError={externalOpenError()}
        checkWebViewAvailable={props.checkWebViewAvailable}
        onOpenExternal={(url) => void handleOpenExternal(url)}
        testID={props.testID}
      />
    );
  }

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
      <BrowserUnsupportedCard
        mode="desktop-unavailable"
        currentUrl={currentUrl()}
        externalOpening={false}
        externalOpenError={null}
        onOpenExternal={() => {}}
        testID={props.testID}
      />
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

  const triggerNewTab = (targetUrl = "about:blank") => {
    props.onOpenNewTab?.({ url: targetUrl, profileId: activeProfileId() });
  };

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
        // Ignore when WebView ref is unmounted.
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
      // Ignore when native view is unmounted.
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
        // Ignore when WebView ref is unmounted.
      }
      return;
    }
    try {
      nativeRef?.command(name, {
        requestId: `ui-${Date.now()}`,
        ...(args ?? {}),
      });
    } catch {
      // Ignore when native view is unmounted.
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
      // Ignore when WebView2 is not mounted.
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

  const submitAnnotation = () => {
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
  };

  return (
    <View testID={props.testID ?? "browser-tab-pane"} class="flex-1 bg-surface-0">
      <BrowserToolbar
        canGoBack={Boolean(tab()?.canGoBack)}
        canGoForward={Boolean(tab()?.canGoForward)}
        loading={Boolean(tab()?.loading)}
        isRemoteHost={Boolean(props.isRemoteHost)}
        proxyStatus={proxyStatus()}
        proxyBusy={proxyBusy()}
        urlDraft={urlDraft()}
        devtoolsEnabled={featureCapabilities.devtools}
        elementAnnotationEnabled={featureCapabilities.elementAnnotation}
        screenshotEnabled={featureCapabilities.screenshot}
        annotateCardOpen={annotateCardOpen()}
        screenshotState={screenshotState()}
        profilePopover={
          <BrowserProfilePopover
            open={profilePopoverOpen()}
            routeKey={routeKey}
            profiles={profiles()}
            activeProfileId={activeProfileId()}
            activeProfileLabel={activeProfileLabel()}
            activeProfileColor={activeProfileColor()}
            newProfileDraft={newProfileDraft()}
            newProfileColor={newProfileColor()}
            profileError={profileError()}
            onOpenChange={(open) => {
              profilePopoverOpen.set(open);
              if (open) {
                newProfileColor.set(pickNextBrowserProfileColor(routeKey));
                loadDesktopState();
              }
            }}
            onSelectProfile={handleSelectProfile}
            onNewProfileDraftChange={(value) => {
              newProfileDraft.set(value);
              if (profileError()) profileError.set(null);
            }}
            onNewProfileColorChange={(color) => newProfileColor.set(color)}
            onCreateProfile={handleCreateProfile}
          />
        }
        viewportPopover={
          <BrowserViewportPopover
            open={viewportPopoverOpen()}
            activeViewportMode={activeViewportMode()}
            activeViewportPreset={activeViewportPreset()}
            activeViewportLabel={activeViewportLabel()}
            activeZoom={activeZoom()}
            customWidthDraft={customWidthDraft()}
            customHeightDraft={customHeightDraft()}
            customViewportError={customViewportError()}
            onOpenChange={(open) => viewportPopoverOpen.set(open)}
            onSelectPreset={(presetId) => {
              setBrowserTabViewport(props.tabId, presetId);
              customViewportError.set(null);
              viewportPopoverOpen.set(false);
            }}
            onCustomWidthChange={(value) => {
              customWidthDraft.set(value);
              if (customViewportError()) customViewportError.set(null);
            }}
            onCustomHeightChange={(value) => {
              customHeightDraft.set(value);
              if (customViewportError()) customViewportError.set(null);
            }}
            onApplyCustomViewport={handleApplyCustomViewport}
            onSelectZoom={(level) => setBrowserTabZoom(props.tabId, level)}
          />
        }
        onUrlInputRef={(node) => {
          urlInputRef = node;
        }}
        onUrlFocus={selectAllUrlBar}
        onUrlChange={(value) => {
          urlDraft.set(value);
          setBrowserUrlDraft(props.tabId, value);
        }}
        onNavigateSubmit={handleNavigateSubmit}
        onBack={() => sendCommand("back")}
        onForward={() => sendCommand("forward")}
        onReloadOrStop={triggerReloadOrStop}
        onToggleProxy={() => void handleToggleProxy()}
        onOpenDevTools={() => {
          if (!featureCapabilities.devtools) return;
          props.onOpenDevTools?.();
          sendCommand("openDevTools");
        }}
        onToggleAnnotate={() => {
          if (!featureCapabilities.elementAnnotation) return;
          const next = !annotateCardOpen();
          annotateCardOpen.set(next);
          if (next) {
            annotateContext.set(null);
            triggerAnnotateContextCapture();
          }
        }}
        onTriggerScreenshot={triggerScreenshot}
        onNewTab={() => triggerNewTab("about:blank")}
      />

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
              onSubmit={submitAnnotation}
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
                onPress={submitAnnotation}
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
                  forwardAutomationCommandResult(hostId, workspaceId, {
                    requestId: event.requestId,
                    ok: Boolean(event.ok),
                    result: event.result,
                    error: event.error,
                  });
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
