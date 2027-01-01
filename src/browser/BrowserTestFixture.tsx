import { mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type { BrowserProfileDto, BrowserProxyStatusDto } from "lyrel-native";
import {
  BrowserDataSettingsSection,
  BrowserTabPane,
  ensureBrowserTab,
  resetBrowserStore,
  updateBrowserTab,
  type BrowserClient,
} from "./index";
import { Button, Separator, Surface } from "../ui";

export const BROWSER_FIXTURE_MODE_KEY = "lyrel.fixture.browser.mode";

function makeProfile(
  route: string,
  id: string,
  label: string,
  isDefault = false,
): BrowserProfileDto {
  return {
    route,
    id,
    label,
    isDefault,
    createdAtMs: 1_700_000_000_000,
    dataDir: `C:/tmp/lyrel-browser/${route}/${id}`,
  };
}

function createFakeBrowserClient(options: {
  route: string;
  remoteActive: boolean;
  onAudit: (line: string) => void;
}): BrowserClient {
  let profiles: BrowserProfileDto[] = [
    makeProfile(options.route, "default", "Default", true),
    makeProfile(options.route, "work", "Work", false),
  ];
  let proxy: BrowserProxyStatusDto = options.remoteActive
    ? {
        hostId: "host-remote",
        active: true,
        localPort: 45123,
        proxyUrl: "socks5://127.0.0.1:45123",
        error: null,
      }
    : {
        hostId: "host-remote",
        active: false,
        localPort: null,
        proxyUrl: null,
        error: null,
      };

  return {
    browserListProfiles(route: string) {
      return profiles.filter((p) => p.route === route).map((p) => ({ ...p }));
    },
    browserCreateProfile(route: string, profileId: string, label?: string | null) {
      const normalized = profileId.trim().toLowerCase();
      if (!normalized || normalized === "default") {
        throw new Error("browser_profile_invalid_id: reserved or empty profile id");
      }
      if (profiles.some((p) => p.route === route && p.id === normalized)) {
        throw new Error("browser_profile_already_exists: profile already exists");
      }
      const created = makeProfile(route, normalized, label?.trim() || profileId.trim(), false);
      profiles = [...profiles, created];
      options.onAudit(`CREATE:${normalized}`);
      return { ...created };
    },
    browserClearProfile(_route: string, profileId: string) {
      options.onAudit(`CLEAR:${profileId}`);
    },
    browserDeleteProfile(route: string, profileId: string) {
      if (profileId === "default") {
        throw new Error("browser_profile_default_protected: cannot delete Default profile");
      }
      profiles = profiles.filter((p) => !(p.route === route && p.id === profileId));
      options.onAudit(`DELETE:${profileId}`);
    },
    browserGetProxyStatus() {
      return { ...proxy };
    },
    async browserEnsureRemoteProxy(profileId: string) {
      proxy = {
        hostId: "host-remote",
        active: true,
        localPort: 45123,
        proxyUrl: "socks5://127.0.0.1:45123",
        error: null,
      };
      options.onAudit(`PROXY_ENSURE:${profileId}`);
      return { ...proxy };
    },
    async browserCloseRemoteProxy() {
      proxy = {
        hostId: "host-remote",
        active: false,
        localPort: null,
        proxyUrl: null,
        error: null,
      };
      options.onAudit("PROXY_CLOSE");
      return { ...proxy };
    },
  };
}

function BrowserTestFixture(): JSX.Element {
  resetBrowserStore();
  setLocale("en");

  const mode = signal("desktop_remote");
  const audit = signal<string[]>([]);
  const newTabs = signal<string[]>([]);
  const openedUrls = signal<string[]>([]);
  const annotations = signal<string[]>([]);
  const screenshots = signal<string[]>([]);
  const activeTabId = signal("browser:host-remote:ws-1:tab-1");
  const ready = signal(false);

  const appendAudit = (line: string) => {
    audit.set([...audit(), line]);
  };

  void (async () => {
    try {
      const saved = await Storage.getItem(BROWSER_FIXTURE_MODE_KEY);
      if (saved) mode.set(saved);
    } catch {
      // keep default
    }
    ready.set(true);
  })();

  const routeKey = "host-remote:ws-1";
  const client = createFakeBrowserClient({
    route: routeKey,
    remoteActive: true,
    onAudit: appendAudit,
  });

  return (
    <Scroll testID="browser-fixture-root" class="flex-1 bg-background">
      <View class="gap-4 p-4">
        {() => {
          if (!ready()) return null;
          const m = mode();
          const webViewAvailable = m === "mobile_webview_ready";
          return (
            <View class="gap-4">
              <View class="min-h-80">
                <BrowserTabPane
                  tabId={activeTabId()}
                  hostId="host-remote"
                  workspaceId="ws-1"
                  routeKey={routeKey}
                  initialUrl="https://example.com/app"
                  initialProfileId="default"
                  isRemoteHost={m === "desktop_remote"}
                  client={client}
                  checkWebViewAvailable={async () => webViewAvailable}
                  openExternalUrl={async (url) => {
                    openedUrls.set([...openedUrls(), url]);
                    appendAudit(`OPEN_URL:${url}`);
                    return { opened: true };
                  }}
                  onOpenNewTab={({ url, profileId }) => {
                    const entry = `${profileId}:${url}`;
                    newTabs.set([...newTabs(), entry]);
                    appendAudit(`NEW_TAB:${entry}`);
                  }}
                  onAnnotateElement={({ url, comment }) => {
                    const entry = `${url}|${comment}`;
                    annotations.set([...annotations(), entry]);
                    appendAudit(`ANNOTATE:${entry}`);
                  }}
                  onScreenshotCaptured={({ url, dataBase64, mimeType }) => {
                    const entry = `${url}|${mimeType}|${dataBase64.length}`;
                    screenshots.set([...screenshots(), entry]);
                    appendAudit(`SCREENSHOT:${entry}`);
                  }}
                />
              </View>

              <View class="flex-row flex-wrap items-center gap-2">
                <Button
                  testID="browser-fixture-sibling-update"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    updateBrowserTab(activeTabId(), {
                      loading: true,
                      canGoBack: true,
                      canGoForward: true,
                      error: "Transient sibling error",
                    });
                  }}
                >
                  Trigger sibling update
                </Button>
                <Button
                  testID="browser-fixture-nav-error"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    updateBrowserTab(activeTabId(), {
                      loading: false,
                      error: "ERR_CONNECTION_REFUSED: http://127.0.0.1:8080",
                    });
                  }}
                >
                  Trigger nav error
                </Button>
                <Button
                  testID="browser-fixture-history-ready"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    updateBrowserTab(activeTabId(), {
                      canGoBack: true,
                      canGoForward: false,
                    });
                  }}
                >
                  Enable back history
                </Button>
                <Button
                  testID="browser-fixture-external-nav"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    updateBrowserTab(activeTabId(), {
                      url: "https://navigated.example/docs",
                      urlDraft: "https://navigated.example/docs",
                      loading: false,
                      error: null,
                    });
                  }}
                >
                  External nav
                </Button>
                <Button
                  testID="browser-fixture-switch-tab"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    const nextId =
                      activeTabId() === "browser:host-remote:ws-1:tab-1"
                        ? "browser:host-remote:ws-1:tab-2"
                        : "browser:host-remote:ws-1:tab-1";
                    if (nextId.endsWith("tab-2")) {
                      ensureBrowserTab({
                        tabId: nextId,
                        hostId: "host-remote",
                        workspaceId: "ws-1",
                        route: routeKey,
                        url: "https://second-tab.example/",
                      });
                    }
                    activeTabId.set(nextId);
                  }}
                >
                  Switch tab
                </Button>
              </View>

              <Separator />

              <BrowserDataSettingsSection
                hostId="host-remote"
                routeKey={routeKey}
                client={client}
              />

              <Surface variant="muted" class="gap-1 p-2">
                <Text testID="browser-audit-log" class="text-xs text-muted-foreground">
                  {audit().join("|") || "EMPTY"}
                </Text>
                <Text testID="browser-new-tabs" class="text-xs text-muted-foreground">
                  {newTabs().join("|") || "NONE"}
                </Text>
                <Text testID="browser-opened-urls" class="text-xs text-muted-foreground">
                  {openedUrls().join("|") || "NONE"}
                </Text>
                <Text testID="browser-annotations" class="text-xs text-muted-foreground">
                  {annotations().join("|") || "NONE"}
                </Text>
                <Text testID="browser-screenshots" class="text-xs text-muted-foreground">
                  {screenshots().join("|") || "NONE"}
                </Text>
              </Surface>
            </View>
          );
        }}
      </View>
    </Scroll>
  );
}

mount(BrowserTestFixture);
