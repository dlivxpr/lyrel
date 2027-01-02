import { cleanup, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { DesktopDaemon, TestGitFixture } from "lyrel-native";
import { BrowserNativeView } from "./BrowserNativeView";
import { Button, Surface } from "../ui";

export const WEBVIEW2_SMOKE_CONFIG_KEY = "lyrel.smoke.webview2.config";

interface SmokeConfig {
  /** Optional pre-started URL; if omitted, the fixture starts an isolated local daemon. */
  url?: string;
  /** Isolated `$LYREL_HOME` directory for the managed daemon started inside the app. */
  daemonHome?: string;
  /** Path to `lyrel-daemon` executable (`shell: false`). */
  daemonExecutable?: string;
  partitionA?: string;
  partitionB?: string;
  /** When true, allocates isolated temp dirs inside the app host via `TestGitFixture`. */
  autoTemp?: boolean;
}

/**
 * Minimal graphical fixture mounting two real Windows WebView2 `BrowserNativeView`
 * instances with distinct per-profile `userDataFolder` partitions against an offline
 * local HTTP endpoint (`127.0.0.1:<ephemeralPort>/healthz`).
 *
 * `DesktopDaemon.startManaged` runs inside this fixture app because under
 * `nsh test --target windows`, native modules execute in the app host rather than
 * in the test runner script.
 */
export default function WebView2SmokeFixture(): JSX.Element {
  const config = signal<SmokeConfig | null>(null);
  const daemonHome = signal<string | null>(null);
  const daemonRunning = signal(false);
  const activeProfile = signal<"default" | "staging">("default");
  const targetUrl = signal<string>("about:blank");
  const readyProfiles = signal<string[]>([]);
  const navOkCount = signal(0);
  const lastNavUrl = signal("");
  const lastError = signal<string | null>(null);
  const blockedUrls = signal<string[]>([]);
  const lastShortcut = signal<string | null>(null);

  let active = true;
  let stopRequested = false;
  let startedHome: string | null = null;
  let inFlightHome: string | null = null;
  const ownedTempRoots: string[] = [];

  const cleanupOwnedTemps = () => {
    while (ownedTempRoots.length > 0) {
      const root = ownedTempRoots.pop();
      if (!root) continue;
      try {
        TestGitFixture.removeTempDir(root);
      } catch {
        // Best-effort cleanup on Windows handle release.
      }
    }
  };

  const stopDaemonIfStarted = () => {
    stopRequested = true;
    const home = startedHome ?? inFlightHome;
    if (home) {
      startedHome = null;
      inFlightHome = null;
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
    cleanupOwnedTemps();
    if (active) daemonRunning.set(false);
  };

  cleanup(() => {
    active = false;
    stopDaemonIfStarted();
  });

  void Storage.getItem(WEBVIEW2_SMOKE_CONFIG_KEY).then(async (raw) => {
    if (!active || stopRequested || !raw) return;
    try {
      const parsed = JSON.parse(raw) as SmokeConfig;
      if (parsed.url === "probe-only") {
        // Headless graphical probe mode: do not start a background daemon.
        return;
      }
      let effectiveDaemonHome = parsed.daemonHome;
      let effectivePartitionA = parsed.partitionA;
      let effectivePartitionB = parsed.partitionB;
      if (parsed.autoTemp || !effectivePartitionA || !effectivePartitionB) {
        const tempA = TestGitFixture.createTempRepo(null, null);
        const tempB = TestGitFixture.createTempRepo(null, null);
        ownedTempRoots.push(tempA.repoRoot, tempB.repoRoot);
        effectivePartitionA = effectivePartitionA ?? tempA.repoRoot;
        effectivePartitionB = effectivePartitionB ?? tempB.repoRoot;
        if (!parsed.url && !effectiveDaemonHome && parsed.daemonExecutable) {
          effectiveDaemonHome = tempA.daemonHome;
        }
      }
      let resolvedUrl = parsed.url ?? "";
      if (!resolvedUrl && effectiveDaemonHome && parsed.daemonExecutable) {
        daemonHome.set(effectiveDaemonHome);
        inFlightHome = effectiveDaemonHome;
        const probe = await DesktopDaemon.startManaged({
          home: effectiveDaemonHome,
          executable: parsed.daemonExecutable,
          listen: "127.0.0.1:0",
          timeoutMs: 15_000,
        });
        inFlightHome = null;
        if (!active || stopRequested) {
          try {
            DesktopDaemon.stop(effectiveDaemonHome, false);
          } catch {
            // Best-effort cleanup.
          }
          cleanupOwnedTemps();
          return;
        }
        startedHome = effectiveDaemonHome;
        daemonRunning.set(true);
        resolvedUrl = `http://${probe.listen as string}/healthz`;
      }
      if (!resolvedUrl) {
        lastError.set("missing smoke URL or daemon config");
        return;
      }
      config.set({
        ...parsed,
        url: resolvedUrl,
        daemonHome: effectiveDaemonHome,
        partitionA: effectivePartitionA,
        partitionB: effectivePartitionB,
      });
      targetUrl.set(resolvedUrl);
    } catch (err) {
      if (active) {
        lastError.set(`init:${err instanceof Error ? err.message : String(err)}`);
      }
    }
  });

  return (
    <View testID="webview2-smoke-root" class="flex-1 gap-3 bg-background p-4">
      <Surface
        variant="card"
        bordered
        class="flex-row flex-wrap items-center justify-between gap-2 p-3"
      >
        <View class="gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            Windows WebView2 Smoke Harness
          </Text>
          <Text testID="wv2-daemon-status" class="text-xs text-muted-foreground">
            {() => `daemon:${daemonRunning() ? "running" : "stopped"} home:${daemonHome() ? "set" : "none"}`}
          </Text>
          <Text testID="wv2-ready-profiles" class="text-xs text-muted-foreground">
            {() => `ready:${readyProfiles().join(",")}`}
          </Text>
          <Text testID="wv2-nav-status" class="text-xs text-muted-foreground">
            {() => `navOk:${navOkCount()} url:${lastNavUrl()}`}
          </Text>
          <Text testID="wv2-blocked" class="text-xs text-warning">
            {() => `blocked:${blockedUrls().join(",")}`}
          </Text>
          <Text testID="wv2-shortcut" class="text-xs text-muted-foreground">
            {() => `shortcut:${lastShortcut() ?? "none"}`}
          </Text>
          {() =>
            lastError() ? (
              <Text testID="wv2-error" class="text-xs text-destructive">
                {`error:${lastError()}`}
              </Text>
            ) : null
          }
        </View>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID="wv2-switch-staging-btn"
            variant="outline"
            size="sm"
            onPress={() => {
              const cfg = config();
              if (cfg?.url) targetUrl.set(cfg.url);
              activeProfile.set("staging");
            }}
          >
            Switch Staging
          </Button>
          <Button
            testID="wv2-switch-default-btn"
            variant="outline"
            size="sm"
            onPress={() => {
              const cfg = config();
              if (cfg?.url) targetUrl.set(cfg.url);
              activeProfile.set("default");
            }}
          >
            Switch Default
          </Button>
          <Button
            testID="wv2-try-js-scheme-btn"
            variant="outline"
            size="sm"
            onPress={() => targetUrl.set("javascript:alert(1)")}
          >
            Test Blocked Scheme
          </Button>
          <Button
            testID="wv2-stop-daemon-btn"
            variant="outline"
            size="sm"
            onPress={stopDaemonIfStarted}
          >
            Stop Daemon
          </Button>
        </View>
      </Surface>

      {() => {
        const cfg = config();
        if (!cfg) {
          return (
            <Text class="text-xs text-muted-foreground">
              Loading smoke configuration...
            </Text>
          );
        }
        const profileId = activeProfile();
        const partitionDir = profileId === "default" ? cfg.partitionA ?? "" : cfg.partitionB ?? "";
        return (
          <View class="min-h-64 flex-1 overflow-hidden rounded-(--radius) border border-border">
            <BrowserNativeView
              testID={`wv2-view-${profileId}`}
              class="flex-1"
              profileId={profileId}
              partitionDir={partitionDir}
              url={targetUrl()}
              onReady={(e) => {
                const pid = e.profileId ?? profileId;
                const prev = readyProfiles();
                if (!prev.includes(pid)) {
                  readyProfiles.set([...prev, pid]);
                }
              }}
              onNavigationStateChange={(e) => {
                if (e.ok) {
                  navOkCount.set(navOkCount() + 1);
                  lastNavUrl.set(e.url ?? "");
                }
              }}
              onBlockedNavigation={(e) => {
                const u = e.url ?? "";
                blockedUrls.set([...blockedUrls(), u]);
              }}
              onShellShortcut={(e) => {
                lastShortcut.set(e.shortcut ?? "unknown");
              }}
              onError={(e) => {
                lastError.set(`${e.code ?? "err"}:${e.message ?? "unknown"}`);
              }}
            />
          </View>
        );
      }}
    </View>
  );
}

mount(() => <WebView2SmokeFixture />);
