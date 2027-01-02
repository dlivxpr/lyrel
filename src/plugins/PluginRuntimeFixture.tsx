import { cleanup, mount, Scroll, signal, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import {
  activeHostForPlugin,
  dedupedSidebarEntries,
  EmbeddedAgentChat,
  HtmlFrame,
  PluginPanelHost,
  PluginScreenHost,
  resetExtensionsRuntime,
  resetPluginSlots,
  resetPluginStateSources,
  resetPluginThemesRegistry,
  resetPluginTranslations,
  resolveWorkspaceRowPluginBadge,
  setSharedAgentObserverFactory,
  translatePlugin,
  type VerifiedPluginFrameMessage,
} from "./index";
import {
  activatePanelExamplePlugin,
  PANEL_EXAMPLE_PANEL_ID,
  PANEL_EXAMPLE_PLUGIN_ID,
  PANEL_EXAMPLE_SCREEN_ID,
} from "./examples/panel_example";
import { Badge, Button, Surface } from "../ui";

/**
 * Self-contained headless fixture exercising the offline Panel example plugin,
 * multi-host Sidebar deduplication, Host Switcher, Screen `param.*` forwarding,
 * isolated per-tab persisted state, Layer 2 DeclarativeSchemaForm + CSP HtmlFrame,
 * and shared ref-counted EmbeddedAgentChat observer.
 */
export function PluginRuntimeFixture(): JSX.Element {
  const ready = signal(false);
  const frameBridgeStatus = signal("idle");
  const lastVerifiedMsg = signal<string>("none");
  const observerSubCount = signal(0);
  const observerTeardownCount = signal(0);
  const activeHostLabel = signal("host-a");

  let frameBridge: {
    csp: string;
    nonce: string;
    submitMessage(rawData: string): { ok: boolean };
    attemptNavigation(url: string): boolean;
  } | null = null;

  resetExtensionsRuntime();
  resetPluginSlots();
  resetPluginStateSources();
  resetPluginTranslations();
  resetPluginThemesRegistry();
  setLocale("en");

  setSharedAgentObserverFactory(() => {
    queueMicrotask(() => observerSubCount.update((n) => n + 1));
    return () => {
      queueMicrotask(() => observerTeardownCount.update((n) => n + 1));
    };
  });

  void activatePanelExamplePlugin({
    hosts: [
      { hostId: "host-a", label: "Host Alpha", connected: true },
      { hostId: "host-b", label: "Host Beta", connected: true },
    ],
  }).then(() => {
    ready.set(true);
  });

  cleanup(() => {
    resetExtensionsRuntime();
    resetPluginSlots();
    resetPluginStateSources();
    resetPluginTranslations();
    resetPluginThemesRegistry();
    setLocale("en");
  });

  return (
    <Scroll testID="plugin-fixture-root" class="flex-1 bg-background text-foreground">
      <View class="gap-4 p-4">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text role="header" class="text-base font-semibold text-foreground">
            Plugin Runtime Fixture
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button
              testID="fixture-locale-zh-btn"
              size="sm"
              variant="outline"
              onPress={() => setLocale("zh-CN")}
            >
              Switch ZH
            </Button>
            <Button
              testID="fixture-locale-en-btn"
              size="sm"
              variant="outline"
              onPress={() => setLocale("en")}
            >
              Switch EN
            </Button>
          </View>
        </View>

        {() => {
          if (!ready()) {
            return <Text class="text-xs text-muted-foreground">Loading plugin fixture...</Text>;
          }

          const sidebarViews = dedupedSidebarEntries("view");
          const sidebarHeaders = dedupedSidebarEntries("header");
          const sidebarFooters = dedupedSidebarEntries("footer");
          const rowBadge = resolveWorkspaceRowPluginBadge({
            hostId: "host-a",
            workspaceId: "ws-1",
            cwd: "/work/repo",
            labels: ["core"],
          });

          return (
            <View class="gap-4">
              {/* Simulated Sidebar slot summary proving single-entry multi-host dedup */}
              <Surface testID="fixture-sidebar-summary" variant="card" bordered radius="md" class="gap-2 p-3">
                <Text testID="fixture-sidebar-view-count" class="text-xs text-foreground tabular-nums">
                  {`sidebar-views:${sidebarViews.length}`}
                </Text>
                <Text testID="fixture-sidebar-header-count" class="text-xs text-foreground tabular-nums">
                  {`sidebar-headers:${sidebarHeaders.length}`}
                </Text>
                <Text testID="fixture-sidebar-footer-count" class="text-xs text-foreground tabular-nums">
                  {`sidebar-footers:${sidebarFooters.length}`}
                </Text>
                {rowBadge ? (
                  <Badge testID="fixture-workspace-row-badge" variant="secondary" size="sm">
                    {rowBadge.label}
                  </Badge>
                ) : null}
                <View class="gap-1.5">
                  {sidebarHeaders.map((entry) =>
                    entry.contribution.render({
                      pluginId: entry.pluginId,
                      hostIds: entry.hostIds,
                      activeHostId: activeHostForPlugin(entry.pluginId),
                      t: (k, p) => translatePlugin(entry.pluginId, k, p),
                    }),
                  )}
                  {sidebarViews.map((entry) =>
                    entry.contribution.render({
                      pluginId: entry.pluginId,
                      hostIds: entry.hostIds,
                      activeHostId: activeHostForPlugin(entry.pluginId),
                      t: (k, p) => translatePlugin(entry.pluginId, k, p),
                    }),
                  )}
                  {sidebarFooters.map((entry) =>
                    entry.contribution.render({
                      pluginId: entry.pluginId,
                      hostIds: entry.hostIds,
                      activeHostId: activeHostForPlugin(entry.pluginId),
                      t: (k, p) => translatePlugin(entry.pluginId, k, p),
                    }),
                  )}
                </View>
              </Surface>

              {/* Plugin Screen forwarding only `param.*` query keys */}
              <PluginScreenHost
                testID="fixture-plugin-screen"
                pluginId={PANEL_EXAMPLE_PLUGIN_ID}
                screenId={PANEL_EXAMPLE_SCREEN_ID}
                rawQuery={{
                  "param.tab": "diagnostics",
                  ignoredSecret: "do-not-pass",
                }}
              />

              {/* Plugin Panel with automatic multi-host Host Switcher */}
              <PluginPanelHost
                testID="fixture-plugin-panel"
                pluginId={PANEL_EXAMPLE_PLUGIN_ID}
                panelId={PANEL_EXAMPLE_PANEL_ID}
                tabId="tab-primary"
                initialHostId="host-a"
                onHostChange={(h) => activeHostLabel.set(h)}
              />

              <Text testID="fixture-active-host" class="text-xs text-muted-foreground">
                {`active-host:${activeHostLabel()}`}
              </Text>

              {/* Dedicated HtmlFrame CSP & structured postMessage verification controls */}
              <HtmlFrame
                testID="fixture-csp-frame"
                pluginId="lyrel.test.frame"
                title="CSP Test Frame"
                html="<p>Isolated</p>"
                resourceDomains={["https://cdn.lyrel.local"]}
                connectDomains={["http://127.0.0.1:6789"]}
                allowedMessageTypes={["demo.ready"]}
                nonce="nonce_test_12345"
                onMessage={(msg: VerifiedPluginFrameMessage) => {
                  lastVerifiedMsg.set(`${msg.type}:${String(msg.payload.ok ?? "")}`);
                }}
                onBridgeReady={(b) => {
                  frameBridge = b;
                }}
              />
              <View class="flex-row flex-wrap items-center gap-2">
                <Button
                  testID="fixture-frame-valid-msg-btn"
                  size="sm"
                  variant="primary"
                  onPress={() => {
                    const res = frameBridge?.submitMessage(
                      JSON.stringify({
                        type: "demo.ready",
                        nonce: "nonce_test_12345",
                        payload: { ok: true },
                      }),
                    );
                    frameBridgeStatus.set(res?.ok ? "msg-ok" : "msg-blocked");
                  }}
                >
                  Send Valid Message
                </Button>
                <Button
                  testID="fixture-frame-bad-nav-btn"
                  size="sm"
                  variant="outline"
                  onPress={() => {
                    const allowed = frameBridge?.attemptNavigation("https://evil.example.com/phish");
                    frameBridgeStatus.set(allowed ? "nav-allowed" : "nav-blocked");
                  }}
                >
                  Test Bad Nav
                </Button>
                <Text testID="fixture-frame-status" class="text-xs text-muted-foreground">
                  {`frame:${frameBridgeStatus()}:${lastVerifiedMsg()}`}
                </Text>
              </View>

              {/* Second EmbeddedAgentChat sharing the exact same observer as Panel Example */}
              <EmbeddedAgentChat
                testID="fixture-second-shared-chat"
                hostId={activeHostLabel()}
                agentId="agent-shared-1"
              />
              <Text testID="fixture-observer-stats" class="text-xs text-muted-foreground tabular-nums">
                {`obs-subs:${observerSubCount()}:teardowns:${observerTeardownCount()}`}
              </Text>
            </View>
          );
        }}
      </View>
    </Scroll>
  );
}

mount(() => <PluginRuntimeFixture />);
