/**
 * Isolated test fixture for Slice 9 Ticket 08 cross-platform notifications,
 * optional Desktop `Tray`, `PermissionGuidance` recovery on `ERR_ACCESS_DENIED`,
 * `fcmDisabled` degradation, Web degradation, and cold-start deep-link guard.
 */
import { cleanup, effect, mount, platform, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale, t } from "nsh/i18n";
import type { PushBridgeStatusDto } from "lyrel-native";
import type { AppSettingsAdapter } from "../components/PermissionGuidance";
import type { AppRoute } from "../router";
import { Button, Surface } from "../ui";
import { createColdStartDeepLinkGuard } from "./deep_link_guard";
import { NotificationsSettingsSection } from "./NotificationsSettingsSection";
import { createNotificationService, type NotificationsAdapter, type TrayAdapter } from "./service";

export const NOTIF_FIXTURE_MODE_KEY = "lyrel.test.notifications.mode";

type FixtureMode =
  | "desktop_ok"
  | "desktop_denied"
  | "ios_cold_start"
  | "android_fcm_disabled_missing"
  | "web_denied";

function parseMode(raw: string | null): FixtureMode {
  switch (raw) {
    case "desktop_denied":
    case "ios_cold_start":
    case "android_fcm_disabled_missing":
    case "web_denied":
      return raw;
    default:
      return "desktop_ok";
  }
}

export function NotificationsFixture(): JSX.Element {
  setLocale("en");
  const mode = signal<FixtureMode>("desktop_ok");
  const hydrated = signal(false);
  const directoryReady = signal(false);
  const activeRouteLabel = signal("home");
  const notice = signal<string | null>(null);
  const shownCount = signal(0);
  const lastShownBody = signal<string>("");
  const lastShownIcon = signal<string>("");
  const lastShownActions = signal<string>("");
  const lastActionEvent = signal<string>("none");
  const lastBadge = signal(0);
  const trayState = signal<"off" | "on">("off");
  const pushSyncSummary = signal("none");
  const trayTooltip = signal("");
  const trayHasTitle = signal(false);
  const streamItems = signal<string[]>(["turn_1"]);

  const appSettingsStub: AppSettingsAdapter = {
    available: async () => platform.os === "ios" || platform.os === "android",
    open: async () => ({ opened: true }),
  };

  let activeService: ReturnType<typeof createNotificationService> | null = null;
  let activeGuard: ReturnType<typeof createColdStartDeepLinkGuard> | null = null;

  const setup = (nextMode: FixtureMode) => {
    activeService?.stop();
    mode.set(nextMode);
    directoryReady.set(nextMode === "desktop_ok" || nextMode === "desktop_denied" || nextMode === "web_denied");
    activeRouteLabel.set("home");
    notice.set(null);

    const isWeb = nextMode === "web_denied";
    const isDenied = nextMode === "desktop_denied";
    const isFcmDisabled = nextMode === "android_fcm_disabled_missing";

    const deniedErr = Object.assign(new Error("Capability denied"), {
      code: "ERR_ACCESS_DENIED",
      permission: "notifications",
    });

    const notificationsAdapter: NotificationsAdapter = {
      permission: async () => {
        if (isDenied) throw deniedErr;
        if (isWeb) return "denied";
        return "granted";
      },
      requestPermission: async () => {
        if (isDenied) throw deniedErr;
        if (isWeb) return "denied";
        return "granted";
      },
      show: async (opts) => {
        if (isDenied) throw deniedErr;
        if (isWeb) return false;
        shownCount.update((n) => n + 1);
        lastShownBody.set(opts.body ?? "");
        lastShownIcon.set(typeof opts.icon === "string" ? opts.icon : opts.icon ? "asset" : "");
        lastShownActions.set(
          opts.actions ? opts.actions.map((a) => `${a.id}:${a.label}`).join(",") : "",
        );
        return true;
      },
      close: async () => {},
      closeAll: async () => {},
      setBadge: async (count) => {
        if (isDenied) throw deniedErr;
        lastBadge.set(count);
      },
      onPress: (listener) => {
        if (isDenied) throw deniedErr;
        void listener;
        return () => {};
      },
    };

    const trayAdapter: TrayAdapter = {
      set: (opts) => {
        if (!opts) {
          trayState.set("off");
          trayTooltip.set("");
          trayHasTitle.set(false);
          return;
        }
        trayState.set("on");
        trayTooltip.set(opts.tooltip ?? "");
        trayHasTitle.set(Array.isArray(opts.title) && opts.title.length > 0);
      },
    };

    const pushStatus: PushBridgeStatusDto = isFcmDisabled
      ? {
          availability: "fcmDisabled",
          provider: "none",
          platform: "android",
          fcmDisabled: true,
          registered: false,
          reason: "FCM disabled in F-Droid build",
        }
      : nextMode === "ios_cold_start"
        ? {
            availability: "available",
            provider: "apns",
            platform: "ios",
            fcmDisabled: false,
            registered: true,
            reason: null,
          }
        : {
            availability: "unavailable",
            provider: "none",
            platform: platform.os,
            fcmDisabled: false,
            registered: false,
            reason: null,
          };

    const guard = createColdStartDeepLinkGuard({
      isDirectoryReady: () => directoryReady(),
      targetExists: (route: AppRoute) => {
        if (route.kind === "agent") {
          return route.agentId === "ag_exists";
        }
        return true;
      },
      onNavigate: (route) => {
        if (route.kind === "agent") {
          activeRouteLabel.set(`agent:${route.hostId}:${route.agentId}`);
        } else {
          activeRouteLabel.set(route.kind);
        }
      },
      onMissingTarget: () => {
        notice.set(t("notifications.missingTargetNotice"));
      },
      onRejected: (reason) => {
        notice.set(t("notifications.rejectedTargetNotice", { reason }));
      },
    });
    activeGuard = guard;

    const service = createNotificationService({
      platform: isWeb
        ? { desktop: false, os: "web" }
        : { desktop: platform.desktop, os: platform.os },
      trayAvailable: nextMode === "desktop_ok" || nextMode === "desktop_denied",
      notifications: notificationsAdapter,
      tray: trayAdapter,
      persistPreferences: false,
      listConnectedHostIds: () => ["host_1"],
      sendPushFrame: async (_hostId, frame) => {
        const prefs = frame.preferences as { hidePreviews?: boolean; filters?: unknown[] } | undefined;
        pushSyncSummary.set(
          `${String(frame.type)}:hidePreviews=${String(prefs?.hidePreviews)}:filters=${JSON.stringify(prefs?.filters ?? [])}`,
        );
      },
      pushBridge: {
        status: () => pushStatus,
        currentToken: () =>
          nextMode === "ios_cold_start"
            ? {
                token: "apns_tok_fixture",
                provider: "apns",
                platform: "ios",
                updatedAtMs: 1,
                revision: 1,
              }
            : null,
        pollChanges: () => [],
        onTokenChange: async () => () => {},
        registerToken: async () => {
          throw new Error("unavailable");
        },
        unregisterToken: async () => false,
      },
      deepLinkGuard: guard,
    });
    activeService = service;
    service.registerActionHandler("approve", (press) => {
      lastActionEvent.set(`${press.action}:${press.id}`);
    });
    service.start();
    hydrated.set(true);
  };

  effect(() => {
    void Storage.getItem(NOTIF_FIXTURE_MODE_KEY).then((raw) => {
      setup(parseMode(raw));
    });
  });

  cleanup(() => {
    activeService?.stop();
  });

  const fixturePlugins = [
    { pluginId: "com.lyrel.ci", label: "CI Notifier" },
    { pluginId: "com.lyrel.digest", label: "Daily Digest" },
  ];

  return (
    <Scroll testID="notifications-fixture" class="flex-1 bg-background">
      <View class="gap-4 p-4">
        {() =>
          notice() ? (
            <Surface testID="fixture-notice-banner" variant="muted" class="p-3">
              <Text class="text-xs text-foreground">{notice()}</Text>
            </Surface>
          ) : null
        }

        <Surface variant="muted" class="gap-2 p-3">
          <Text testID="fixture-route" class="text-xs text-foreground">
            {() => `route=${activeRouteLabel()}`}
          </Text>
          <Text testID="fixture-shown" class="text-xs text-foreground">
            {() => `shown=${shownCount()};body=${lastShownBody()}`}
          </Text>
          <Text testID="fixture-shown-meta" class="text-xs text-foreground">
            {() => `icon=${lastShownIcon()};actions=${lastShownActions()};actionEvent=${lastActionEvent()}`}
          </Text>
          <Text testID="fixture-badge" class="text-xs text-foreground">
            {() => `badge=${lastBadge()}`}
          </Text>
          <Text testID="fixture-tray" class="text-xs text-foreground">
            {() => `tray=${trayState()};title=${trayHasTitle()};tooltip=${trayTooltip()}`}
          </Text>
          <Text testID="fixture-push" class="text-xs text-foreground">
            {() => `push=${pushSyncSummary()}`}
          </Text>
          <Text testID="fixture-stream" class="text-xs text-foreground">
            {() => `stream=${streamItems().join(",")}`}
          </Text>
        </Surface>

        <View class="flex-row flex-wrap gap-2">
          <Button
            testID="fixture-emit-local-btn"
            variant="outline"
            size="sm"
            onPress={() =>
              void activeService?.showLocalNotification({
                id: "agent:host_1:ag_exists",
                title: "Build finished",
                body: "Secret prompt text",
                icon: "asset:/notify.png",
                actions: [{ id: "approve", label: "Approve secret" }],
              })
            }
          >
            Emit local
          </Button>
          <Button
            testID="fixture-press-action-btn"
            variant="outline"
            size="sm"
            onPress={() => activeService?.handleNotificationPress("agent:host_1:ag_exists", "approve")}
          >
            Press action
          </Button>
          <Button
            testID="fixture-set-badge-btn"
            variant="outline"
            size="sm"
            onPress={() => void activeService?.setUnreadCount(4)}
          >
            Set badge 4
          </Button>
          <Button
            testID="fixture-press-existing-btn"
            variant="outline"
            size="sm"
            onPress={() => activeService?.handleNotificationPress("agent:host_1:ag_exists")}
          >
            Press existing
          </Button>
          <Button
            testID="fixture-press-missing-btn"
            variant="outline"
            size="sm"
            onPress={() => activeService?.handleNotificationPress("agent:host_1:ag_missing")}
          >
            Press missing
          </Button>
          <Button
            testID="fixture-dir-ready-btn"
            variant="primary"
            size="sm"
            onPress={() => {
              directoryReady.set(true);
              activeGuard?.flushIfReady();
            }}
          >
            Directory ready
          </Button>
          <Button
            testID="fixture-push-stream-btn"
            variant="ghost"
            size="sm"
            onPress={() => streamItems.update((prev) => [...prev, `turn_${prev.length + 1}`])}
          >
            Append stream
          </Button>
        </View>

        {() =>
          hydrated() && activeService ? (
            <NotificationsSettingsSection
              service={activeService}
              plugins={fixturePlugins}
              appSettings={appSettingsStub}
              platformOverride={
                mode() === "web_denied"
                  ? { desktop: false, os: "web" }
                  : { desktop: platform.desktop, os: platform.os }
              }
            />
          ) : null
        }
      </View>
    </Scroll>
  );
}

mount(NotificationsFixture);
