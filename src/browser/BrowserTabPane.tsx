import {
  cleanup,
  effect,
  keymap,
  openUrl,
  platform,
  signal,
  Text,
  View,
  WebView,
  type InputRef,
  type JSX,
  type NativeComponentRef,
} from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type BrowserProfileDto, type HostApi } from "lyrel-native";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  Badge,
  Button,
  Empty,
  Field,
  Icon,
  IconButton,
  Input,
  Popover,
  Separator,
  StatusPill,
  Surface,
} from "../ui";
import {
  createHostBrowserClient,
  normalizeBrowserUrl,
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
  getBrowserProfiles,
  getBrowserProxyStatus,
  getBrowserTab,
  refreshBrowserProfiles,
  refreshBrowserProxyStatus,
  setBrowserTabBlockedBanner,
  setBrowserTabPopupBanner,
  setBrowserTabProfile,
  setBrowserTabViewport,
  setBrowserUrlDraft,
  updateBrowserTab,
} from "./store";
import {
  getBrowserViewportPreset,
  resolveBrowserFeatureCapabilities,
  supportsBrowserNativeSurface,
  BROWSER_VIEWPORT_PRESETS,
} from "./viewport";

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
  /** Called when a new browser Tab should open (inheriting `profileId`). */
  onOpenNewTab?: (opts: { url: string; profileId: string }) => void;
  /** Called when a desktop shell shortcut is handled. */
  onShellShortcut?: (shortcut: BrowserShellShortcut) => void;
  /** Optional stable test identifier. */
  testID?: string;
}

function formatProfileLabel(profile: BrowserProfileDto | undefined, fallbackId: string): string {
  if (profile) {
    return profile.isDefault ? t("browser.profile.defaultLabel") : profile.label;
  }
  return fallbackId === "default" ? t("browser.profile.defaultLabel") : fallbackId;
}

function isHttpUrl(url: string): boolean {
  return /^https?:\/\//i.test(url.trim());
}

function sanitizeBannerText(raw: string): string {
  return redactSecretsInMessage(raw.replace(/((?:https?|wss?):\/\/)[^/@\s]+@/gi, "$1***@"));
}

/**
 * Cross-platform in-app browser **Tab**:
 * - **Desktop**: native `lyrel/browser-webview`, URL bar, Back/Forward/Reload,
 *   multi-profile switcher `Popover`, shared remote SOCKS5 proxy status pill,
 *   controlled OAuth popup & blocked-scheme banners, and `Cmd/Ctrl+T/L/R` shell shortcuts.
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

  const featureCapabilities = resolveBrowserFeatureCapabilities(platform.os);
  if (!supportsBrowserNativeSurface(platform.os, mode)) {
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
  let urlInputRef: InputRef | null = null;
  let disposed = false;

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
  const profileError = signal<string | null>(null);
  const proxyBusy = signal(false);
  const screenshotState = signal<"idle" | "pending" | "captured" | "failed">("idle");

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
  const activeProfileLabel = () => formatProfileLabel(activeProfile(), activeProfileId());
  const activeViewport = () => getBrowserViewportPreset(tab()?.viewportId);
  const proxyStatus = () => (hostId ? getBrowserProxyStatus(hostId) : null);

  // DIV-023: Register this desktop WebView2 tab as a daemon Browser Automation Host (fail-closed command set).
  const IMPLEMENTED_WEBVIEW_COMMANDS = [
    "navigate",
    "back",
    "forward",
    "reload",
    "clearProfileData",
    "keypress",
    "evaluate",
    "snapshot",
    "screenshot",
  ];
  let automationHostApi: HostApi | null = null;
  let automationSubId: string | null = null;
  let unsubAutomationReq: (() => void) | null = null;

  if (hostId && !props.client) {
    queueMicrotask(() => {
      if (disposed) return;
      try {
        const api = HostRuntime.getApi(hostId);
        automationHostApi = api;
        void api
          .registerBrowserHost(
            "desktop_webview",
            "Lyrel Desktop Browser",
            props.tabId,
            "main",
            null,
            IMPLEMENTED_WEBVIEW_COMMANDS,
          )
          .then((res) => {
            if (disposed) {
              if (res?.subscriptionId) {
                void api.unregisterBrowserHost(res.subscriptionId).catch(() => {});
              }
              return;
            }
            automationSubId = res?.subscriptionId ?? null;
          })
          .catch(() => {});
        unsubAutomationReq = api.onBrowserAutomationRequest((evt) => {
          if (disposed || !nativeRef) return;
          const payload = evt as unknown as {
            requestId?: string;
            command?: string;
            args?: Record<string, unknown>;
          };
          if (!payload.requestId || !payload.command) return;
          if (!IMPLEMENTED_WEBVIEW_COMMANDS.includes(payload.command)) {
            try {
              api.sendBrowserAutomationResponse(
                JSON.stringify({
                  requestId: payload.requestId,
                  ok: false,
                  error: `Unsupported command: ${payload.command}`,
                }),
              );
            } catch {
              // Ignore disconnected response channel.
            }
            return;
          }
          try {
            nativeRef.command(payload.command, {
              requestId: payload.requestId,
              ...(payload.args ?? {}),
            });
          } catch (err) {
            try {
              api.sendBrowserAutomationResponse(
                JSON.stringify({
                  requestId: payload.requestId,
                  ok: false,
                  error: String(err),
                }),
              );
            } catch {
              // Ignore disconnected response channel.
            }
          }
        });
      } catch {
        // Fail-open when HostApi is unavailable in headless/stubbed tests.
      }
    });
  }

  cleanup(() => {
    unsubAutomationReq?.();
    unsubAutomationReq = null;
    if (automationHostApi && automationSubId) {
      void automationHostApi.unregisterBrowserHost(automationSubId).catch(() => {});
    }
    automationHostApi?.dispose();
    automationHostApi = null;
    automationSubId = null;
  });

  const sendCommand = (name: string, args?: Record<string, unknown>) => {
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

  const focusUrlBar = () => {
    try {
      urlInputRef?.focus();
      const len = (tab()?.urlDraft ?? "").length;
      urlInputRef?.setSelection(0, len);
    } catch {
      // Ignore if input ref is not yet mounted.
    }
  };

  const triggerReload = () => {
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
      triggerReload();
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
    const raw = tab()?.urlDraft ?? "";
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
    setBrowserTabBlockedBanner(props.tabId, null);
    updateBrowserTab(props.tabId, {
      url: parsed.url,
      urlDraft: parsed.url,
      loading: true,
      error: null,
    });
    sendCommand("navigate", { url: parsed.url });
  };

  const handleSelectProfile = (profileId: string) => {
    setBrowserTabProfile(props.tabId, profileId);
    profileError.set(null);
    profilePopoverOpen.set(false);
  };

  const handleCreateProfile = () => {
    if (!resolvedClient) return;
    const raw = newProfileDraft().trim();
    if (!raw) return;
    const res = createBrowserProfile(resolvedClient, routeKey, raw, raw);
    if (!res.ok) {
      profileError.set(t("browser.profile.createError", { error: res.error }));
      return;
    }
    newProfileDraft.set("");
    profileError.set(null);
    setBrowserTabProfile(props.tabId, res.profile.id);
    profilePopoverOpen.set(false);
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
    <View testID={props.testID ?? "browser-tab-pane"} class="flex-1 bg-background">
      {/* Toolbar */}
      <View class="flex-row items-center gap-1.5 border-b border-border bg-card px-2 py-1.5">
        <IconButton
          testID="browser-back-btn"
          icon="chevron-left"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("browser.toolbar.back")}
          onPress={() => sendCommand("back")}
        />
        <IconButton
          testID="browser-forward-btn"
          icon="chevron-right"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("browser.toolbar.forward")}
          onPress={() => sendCommand("forward")}
        />
        <IconButton
          testID="browser-reload-btn"
          icon="rotate-cw"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("browser.toolbar.reload")}
          onPress={triggerReload}
        />

        <View class="min-w-0 flex-1 flex-row items-center gap-1">
          <View class="min-w-0 flex-1">
            <Input
              ref={(node) => {
                urlInputRef = node;
              }}
              testID="browser-url-input"
              size="sm"
              value={tab()?.urlDraft ?? ""}
              placeholder={t("browser.toolbar.urlPlaceholder")}
              accessibilityLabel={t("browser.toolbar.urlLabel")}
              returnKeyType="go"
              onChange={({ value }) => setBrowserUrlDraft(props.tabId, value)}
              onSubmit={handleNavigateSubmit}
            />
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

        <Popover
          open={viewportPopoverOpen()}
          placement="bottom"
          align="end"
          onOpenChange={({ open }) => viewportPopoverOpen.set(open)}
          trigger={
            <Button
              testID="browser-viewport-trigger"
              variant="outline"
              size="sm"
              hasPopup
              expanded={viewportPopoverOpen()}
              accessibilityLabel={t("browser.viewport.switcherLabel", {
                name: t(activeViewport().labelKey as Parameters<typeof t>[0]),
              })}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="smartphone" size="sm" tone="muted-foreground" />
                <Text class="max-w-28 truncate text-xs font-medium text-foreground">
                  {() => t(activeViewport().labelKey as Parameters<typeof t>[0])}
                </Text>
              </View>
            </Button>
          }
        >
          <View testID="browser-viewport-popover-content" class="w-72 gap-1">
            <Text role="header" class="px-1 text-xs font-semibold text-foreground">
              {t("browser.viewport.heading")}
            </Text>
            {() =>
              BROWSER_VIEWPORT_PRESETS.map((preset) => {
                const selected = preset.id === activeViewport().id;
                const dimensions = preset.width && preset.height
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
                      viewportPopoverOpen.set(false);
                    }}
                    class="w-full justify-between"
                  >
                    <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                      <Text class="truncate text-xs text-foreground">
                        {t(preset.labelKey as Parameters<typeof t>[0])}
                      </Text>
                      <Text class="text-xs tabular-nums text-muted-foreground">{dimensions}</Text>
                    </View>
                  </Button>
                );
              })
            }
          </View>
        </Popover>

        <Popover
          open={profilePopoverOpen()}
          placement="bottom"
          align="end"
          onOpenChange={({ open }) => {
            profilePopoverOpen.set(open);
            if (open) loadDesktopState();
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
                <Icon name="globe" size="sm" tone="muted-foreground" />
                <Text class="text-xs font-medium text-foreground">{activeProfileLabel()}</Text>
              </View>
            </Button>
          }
        >
          <View testID="browser-profile-popover-content" class="w-64 gap-2.5">
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("browser.profile.heading")}
            </Text>

            <View class="gap-1">
              {() =>
                profiles().map((profile) => {
                  const selected = profile.id === activeProfileId();
                  const label = formatProfileLabel(profile, profile.id);
                  return (
                    <Button
                      testID={`browser-profile-option-${profile.id}`}
                      variant="ghost"
                      size="sm"
                      selected={selected}
                      onPress={() => handleSelectProfile(profile.id)}
                      class="w-full justify-between"
                    >
                      <View class="w-full flex-row items-center justify-between gap-2">
                        <View class="flex-row items-center gap-1.5">
                          <Text class="text-xs font-medium text-foreground">{label}</Text>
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
              <View class="flex-row items-center gap-1.5">
                <View class="min-w-0 flex-1">
                  <Input
                    testID="browser-profile-create-input"
                    size="sm"
                    value={newProfileDraft()}
                    placeholder={t("browser.profile.createPlaceholder")}
                    onChange={({ value }) => newProfileDraft.set(value)}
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
            </Field>
          </View>
        </Popover>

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

        {() =>
          featureCapabilities.screenshot ? (
            <Button
              testID="browser-screenshot-btn"
              variant="outline"
              size="sm"
              loading={screenshotState() === "pending"}
              accessibilityLabel={t("browser.toolbar.screenshot")}
              onPress={triggerScreenshot}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="download" size="sm" tone="muted-foreground" />
                <Text class="text-xs text-foreground">
                  {() =>
                    screenshotState() === "captured"
                      ? t("browser.toolbar.screenshotCaptured")
                      : screenshotState() === "failed"
                        ? t("browser.toolbar.screenshotFailed")
                        : t("browser.toolbar.screenshot")}
                </Text>
              </View>
            </Button>
          ) : null
        }

        <IconButton
          testID="browser-new-tab-btn"
          icon="plus"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("browser.toolbar.newTab")}
          onPress={() => triggerNewTab("about:blank")}
        />
      </View>

      {/* Banners */}
      {() => {
        const blocked = tab()?.blockedBanner;
        if (!blocked) return null;
        return (
          <View
            testID="browser-blocked-banner"
            class="flex-row items-center justify-between gap-2 border-b border-destructive/30 bg-destructive/10 px-3 py-1.5"
          >
            <View class="min-w-0 flex-1 flex-row items-center gap-2">
              <Icon name="alert-triangle" size="sm" tone="destructive" />
              <Text class="min-w-0 flex-1 text-xs text-destructive">{blocked}</Text>
            </View>
            <IconButton
              testID="browser-blocked-dismiss-btn"
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("browser.banners.dismiss")}
              onPress={() => setBrowserTabBlockedBanner(props.tabId, null)}
            />
          </View>
        );
      }}

      {() => {
        const popup = tab()?.popupBanner;
        if (!popup) return null;
        return (
          <View
            testID="browser-popup-banner"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-muted px-3 py-1.5"
          >
            <View class="min-w-0 flex-1 flex-row items-center gap-2">
              <Icon name="external-link" size="sm" tone="info" />
              <Text class="min-w-0 flex-1 text-xs text-foreground">{popup}</Text>
            </View>
            <IconButton
              testID="browser-popup-dismiss-btn"
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("browser.banners.dismiss")}
              onPress={() => setBrowserTabPopupBanner(props.tabId, null)}
            />
          </View>
        );
      }}

      {() => {
        const err = tab()?.error;
        if (!err) return null;
        return (
          <View
            testID="browser-error-banner"
            class="flex-row items-center justify-between gap-2 border-b border-destructive/30 bg-destructive/10 px-3 py-1.5"
          >
            <View class="min-w-0 flex-1 flex-row items-center gap-2">
              <Icon name="alert-circle" size="sm" tone="destructive" />
              <Text class="min-w-0 flex-1 text-xs text-destructive">
                {t("browser.banners.loadError", { message: err })}
              </Text>
            </View>
            <IconButton
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("browser.banners.dismiss")}
              onPress={() => updateBrowserTab(props.tabId, { error: null })}
            />
          </View>
        );
      }}

      {/* Native WebView2 surface */}
      <View class="min-h-0 flex-1 items-center justify-center overflow-hidden bg-muted p-2">
        <View
          testID="browser-viewport-frame"
          class={`${activeViewport().frameClass} min-h-0 overflow-hidden rounded-(--radius) border border-border bg-background shadow-lg`}
        >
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
          onReady={() => updateBrowserTab(props.tabId, { ready: true, error: null })}
          onNavigationStateChange={(event) => {
            updateBrowserTab(props.tabId, {
              loading: false,
              ...(event.url ? { url: event.url, urlDraft: event.url } : {}),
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
            setBrowserTabBlockedBanner(
              props.tabId,
              t("browser.banners.blockedScheme", { url: sanitizeBannerText(event.url ?? "") }),
            );
          }}
          onShellShortcut={(event) => handleShellShortcut(event.shortcut)}
          onCommandResult={(event) => {
            if (event.command === "screenshot" && event.requestId?.startsWith("ui-")) {
              screenshotState.set(event.ok ? "captured" : "failed");
            }
            if (automationHostApi && event.requestId && !event.requestId.startsWith("ui-")) {
              try {
                automationHostApi.sendBrowserAutomationResponse(JSON.stringify(event));
              } catch {
                // Ignore disconnected response channel.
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
        </View>
      </View>
    </View>
  );
}
