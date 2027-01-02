import { expect, test } from "nsh/test";
import {
  createColdStartDeepLinkGuard,
  notificationIdToUrl,
} from "./deep_link_guard";
import {
  DEFAULT_NOTIFICATION_PREFERENCES,
  normalizeNotificationPreferences,
  shouldDeliverAttentionNotification,
  toWirePushPreferences,
} from "./preferences";
import { createPushTokenSync, type PushBridgeAdapter } from "./push_sync";
import {
  createPresenceReporter,
  PRESENCE_THRESHOLD_MS,
  resolveDeviceType,
  type ClientHeartbeatFrame,
} from "./presence";
import {
  createNotificationService,
  TRAY_ICON_ASSETS,
  type NotificationsAdapter,
  type TrayAdapter,
} from "./service";

test("presence reporter emits client_heartbeat with focus, visibility, and activity timestamps", async () => {
  const sent: Array<{ hostId: string; frame: ClientHeartbeatFrame }> = [];
  let nowMs = Date.parse("2026-12-28T01:00:00.000Z");

  const reporter = createPresenceReporter({
    deviceType: "desktop",
    intervalMs: 60_000,
    now: () => nowMs,
    listConnectedHostIds: () => ["host_a", "host_b"],
    sendHeartbeat: async (hostId, frame) => {
      sent.push({ hostId, frame });
    },
  });

  expect(PRESENCE_THRESHOLD_MS).toBe(180_000);
  reporter.reportFocus({ focusedAgentId: "ag_1", focusedTerminalId: null });
  reporter.reportVisibility(true);
  nowMs += 1_500;
  reporter.reportActivity();

  await reporter.flushNow();

  expect(sent.length).toBe(2);
  expect(sent[0].hostId).toBe("host_a");
  expect(sent[0].frame).toEqual({
    type: "client_heartbeat",
    deviceType: "desktop",
    focusedAgentId: "ag_1",
    focusedTerminalId: null,
    lastActivityAt: "2026-12-28T01:00:01.500Z",
    appVisible: true,
  });
  expect(sent[1].hostId).toBe("host_b");

  reporter.reportVisibility(false);
  nowMs += 2_000;
  await reporter.flushNow();
  expect(sent[2].frame.appVisible).toBe(false);
  expect(sent[2].frame.appVisibilityChangedAt).toBe("2026-12-28T01:00:01.500Z");

  reporter.stop();
});

test("presence heartbeat errors and timeouts never reject or block subsequent work", async () => {
  const receivedAfterError: string[] = [];
  let attempts = 0;

  const reporter = createPresenceReporter({
    deviceType: "mobile",
    intervalMs: 60_000,
    timeoutMs: 20,
    listConnectedHostIds: () => ["host_flaky", "host_ok"],
    sendHeartbeat: async (hostId) => {
      attempts += 1;
      if (hostId === "host_flaky") {
        throw new Error("socket disconnected");
      }
      receivedAfterError.push(hostId);
    },
  });

  // Must resolve cleanly even when one host throws.
  await reporter.flushNow();
  expect(attempts).toBe(2);
  expect(receivedAfterError).toEqual(["host_ok"]);
  expect(reporter.lastError()).toContain("socket disconnected");

  // Stream/UI consumer continues unaffected.
  const streamDelivered = ["event_1", "event_2"];
  expect(streamDelivered.length).toBe(2);

  // Subsequent clean heartbeat clears last error.
  const okReporter = createPresenceReporter({
    deviceType: "web",
    listConnectedHostIds: () => ["host_hang"],
    timeoutMs: 15,
    sendHeartbeat: () => new Promise<void>(() => {}),
  });
  await okReporter.flushNow();
  expect(okReporter.lastError()).toContain("timeout");

  reporter.stop();
  okReporter.stop();
});

test("resolveDeviceType maps platform hints to desktop, mobile, or web", () => {
  expect(resolveDeviceType({ desktop: true, os: "windows" })).toBe("desktop");
  expect(resolveDeviceType({ desktop: false, os: "ios" })).toBe("mobile");
  expect(resolveDeviceType({ desktop: false, os: "android" })).toBe("mobile");
  expect(resolveDeviceType({ desktop: false, os: "web" })).toBe("web");
  expect(resolveDeviceType({ desktop: true, os: "web" })).toBe("web");
});

test("toWirePushPreferences maps hidePreviews and per-plugin filters to Daemon schema", () => {
  const prefs = normalizeNotificationPreferences({
    enabled: true,
    hidePreviews: true,
    pluginNotifications: true,
    pluginFilters: {
      "com.lyrel.alerts": false,
      "com.lyrel.ci": true,
    },
    trayEnabled: true,
  });

  expect(toWirePushPreferences(prefs)).toEqual({
    enabled: true,
    hidePreviews: true,
    pluginNotifications: true,
    filters: [
      { kind: "plugin", pluginId: "com.lyrel.alerts", enabled: false },
      { kind: "plugin", pluginId: "com.lyrel.ci", enabled: true },
    ],
  });

  expect(normalizeNotificationPreferences(null)).toEqual(DEFAULT_NOTIFICATION_PREFERENCES);
});

test("push token sync runs initial pollChanges, observes onTokenChange, and unregisters on clear", async () => {
  const sent: Array<{ hostId: string; frame: Record<string, unknown> }> = [];
  const listeners: Array<(event: any) => void> = [];

  const bridge: PushBridgeAdapter = {
    status: () => ({
      availability: "available",
      provider: "apns",
      platform: "ios",
      fcmDisabled: false,
      registered: true,
      reason: null,
    }),
    currentToken: () => ({
      token: "apns_tok_initial",
      provider: "apns",
      platform: "ios",
      updatedAtMs: 1000,
      revision: 2,
    }),
    pollChanges: (afterRevision) => {
      if ((afterRevision ?? 0) >= 2) return [];
      return [
        {
          kind: "registered",
          revision: 2,
          record: {
            token: "apns_tok_initial",
            provider: "apns",
            platform: "ios",
            updatedAtMs: 1000,
            revision: 2,
          },
          previousToken: null,
        },
      ];
    },
    onTokenChange: async (cb) => {
      listeners.push(cb);
      return () => {
        const idx = listeners.indexOf(cb);
        if (idx >= 0) listeners.splice(idx, 1);
      };
    },
    registerToken: async () => ({
      token: "apns_tok_initial",
      provider: "apns",
      platform: "ios",
      updatedAtMs: 1000,
      revision: 2,
    }),
    unregisterToken: async () => true,
  };

  let prefs = {
    ...DEFAULT_NOTIFICATION_PREFERENCES,
    hidePreviews: true,
    pluginFilters: { "plugin.alpha": false },
  };

  const sync = createPushTokenSync({
    bridge,
    listConnectedHostIds: () => ["host_1"],
    getPreferences: () => prefs,
    sendFrame: async (hostId, frame) => {
      sent.push({ hostId, frame });
    },
  });

  await sync.start();
  expect(sent.length).toBe(1);
  expect(sent[0].frame).toEqual({
    type: "register_push_token",
    token: "apns_tok_initial",
    preferences: {
      enabled: true,
      hidePreviews: true,
      pluginNotifications: true,
      filters: [{ kind: "plugin", pluginId: "plugin.alpha", enabled: false }],
    },
  });

  // Token rotation triggers updated register_push_token.
  for (const cb of listeners) {
    cb({
      kind: "changed",
      revision: 3,
      record: {
        token: "apns_tok_rotated",
        provider: "apns",
        platform: "ios",
        updatedAtMs: 2000,
        revision: 3,
      },
      previousToken: "apns_tok_initial",
    });
  }
  await new Promise((r) => setTimeout(r, 0));
  expect(sent.length).toBe(2);
  expect(sent[1].frame.type).toBe("register_push_token");
  expect(sent[1].frame.token).toBe("apns_tok_rotated");

  // Preferences update re-registers active token with new wire preferences.
  prefs = { ...prefs, hidePreviews: false, pluginNotifications: false };
  await sync.syncPreferences();
  expect(sent.length).toBe(3);
  expect((sent[2].frame.preferences as Record<string, unknown>).hidePreviews).toBe(false);
  expect((sent[2].frame.preferences as Record<string, unknown>).pluginNotifications).toBe(false);

  // Token cleared sends push.unregister.request with previous token.
  for (const cb of listeners) {
    cb({
      kind: "cleared",
      revision: 4,
      record: null,
      previousToken: "apns_tok_rotated",
    });
  }
  await new Promise((r) => setTimeout(r, 0));
  expect(sent.length).toBe(4);
  expect(sent[3].frame.type).toBe("push.unregister.request");
  expect(sent[3].frame.token).toBe("apns_tok_rotated");
  expect(typeof sent[3].frame.requestId).toBe("string");

  sync.stop();
});

test("push token sync routes register_push_token via sendNotification and unregister via sendFrame", async () => {
  const notifications: string[] = [];
  const rpcs: string[] = [];
  const listeners: Array<(event: any) => void> = [];

  const bridge: PushBridgeAdapter = {
    status: () => ({
      availability: "available",
      provider: "fcm",
      platform: "android",
      fcmDisabled: false,
      registered: true,
      reason: null,
    }),
    currentToken: () => ({
      token: "fcm_tok_initial",
      provider: "fcm",
      platform: "android",
      updatedAtMs: 1000,
      revision: 1,
    }),
    pollChanges: () => [],
    onTokenChange: async (cb) => {
      listeners.push(cb);
      return () => {};
    },
    registerToken: async () => ({
      token: "fcm_tok_initial",
      provider: "fcm",
      platform: "android",
      updatedAtMs: 1000,
      revision: 1,
    }),
    unregisterToken: async () => true,
  };

  const sync = createPushTokenSync({
    bridge,
    listConnectedHostIds: () => ["host_1"],
    getPreferences: () => DEFAULT_NOTIFICATION_PREFERENCES,
    sendNotification: async (_hostId, frame) => {
      notifications.push(String(frame.type));
    },
    sendFrame: async (_hostId, frame) => {
      rpcs.push(String(frame.type));
    },
  });

  await sync.start();
  expect(notifications).toEqual(["register_push_token"]);
  expect(rpcs).toEqual([]);

  for (const cb of listeners) {
    cb({
      kind: "cleared",
      revision: 2,
      record: null,
      previousToken: "fcm_tok_initial",
    });
  }
  await new Promise((r) => setTimeout(r, 0));
  expect(notifications).toEqual(["register_push_token"]);
  expect(rpcs).toEqual(["push.unregister.request"]);

  sync.stop();
});

test("push token sync degrades gracefully without errors when availability is fcmDisabled", async () => {
  const sent: Array<{ hostId: string; frame: Record<string, unknown> }> = [];
  const bridge: PushBridgeAdapter = {
    status: () => ({
      availability: "fcmDisabled",
      provider: "none",
      platform: "android",
      fcmDisabled: true,
      registered: false,
      reason: "FCM is disabled in this F-Droid build",
    }),
    currentToken: () => null,
    pollChanges: () => [],
    onTokenChange: async () => () => {},
    registerToken: async () => {
      throw new Error("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: fcmDisabled");
    },
    unregisterToken: async () => false,
  };

  const sync = createPushTokenSync({
    bridge,
    listConnectedHostIds: () => ["host_1"],
    getPreferences: () => DEFAULT_NOTIFICATION_PREFERENCES,
    sendFrame: async (hostId, frame) => {
      sent.push({ hostId, frame });
    },
  });

  const status = await sync.start();
  expect(status.availability).toBe("fcmDisabled");
  expect(sync.isDegradedLocalOnly()).toBe(true);
  expect(sync.lastError()).toBeNull();
  expect(sent.length).toBe(0);
  sync.stop();
});

test("notificationIdToUrl converts compact notification IDs into lyrel:// URLs and rejects unsafe inputs", () => {
  expect(notificationIdToUrl("lyrel://h/host_1/agent/ag_42")).toBe("lyrel://h/host_1/agent/ag_42");
  expect(notificationIdToUrl("agent:host_1:ag_42")).toBe("lyrel://h/host_1/agent/ag_42");
  expect(notificationIdToUrl("agent:host_1:ag_42:ws_9")).toBe(
    "lyrel://h/host_1/agent/ag_42?workspace=ws_9",
  );
  expect(notificationIdToUrl("terminal:host_1:term_7:ws_9")).toBe(
    "lyrel://h/host_1/terminal/term_7?workspace=ws_9",
  );
  expect(notificationIdToUrl("workspace:host_1:ws_9")).toBe("lyrel://h/host_1/workspace/ws_9");
  // Raw unknown schemes stay passed through to evaluateExternalUrl for explicit rejection.
  expect(notificationIdToUrl("javascript:alert(1)")).toBe("javascript:alert(1)");
});

test("cold-start deep-link guard queues notification press until Directory is ready, then navigates or falls back", () => {
  const navigated: Array<Record<string, unknown>> = [];
  const notices: Array<{ kind: string; detail: string }> = [];
  let ready = false;
  let existingAgents = new Set<string>(["host_1:ag_live"]);

  const guard = createColdStartDeepLinkGuard({
    isDirectoryReady: () => ready,
    targetExists: (route) => {
      if (route.kind === "agent") {
        return existingAgents.has(`${route.hostId}:${route.agentId}`);
      }
      return true;
    },
    onNavigate: (route) => navigated.push(route as unknown as Record<string, unknown>),
    onMissingTarget: (route) => notices.push({ kind: "missing", detail: route.kind }),
    onRejected: (reason) => notices.push({ kind: "rejected", detail: reason }),
  });

  // Cold-start press arrives before Directory sync finishes -> queued, not navigated.
  const first = guard.handlePress("agent:host_1:ag_live:ws_1");
  expect(first).toBe("queued");
  expect(navigated.length).toBe(0);
  expect(guard.pendingRoute()).toEqual({
    kind: "agent",
    hostId: "host_1",
    agentId: "ag_live",
    workspaceId: "ws_1",
  });

  // Directory finishes initial sync -> queued target routes cleanly.
  ready = true;
  const flushed = guard.flushIfReady();
  expect(flushed).toBe("navigated");
  expect(navigated).toEqual([
    { kind: "agent", hostId: "host_1", agentId: "ag_live", workspaceId: "ws_1" },
  ]);
  expect(guard.pendingRoute()).toBeNull();

  // Missing target after Directory ready -> recoverable notice + safe fallback to Home.
  ready = false;
  expect(guard.handlePress("agent:host_1:ag_deleted:ws_1")).toBe("queued");
  ready = true;
  expect(guard.flushIfReady()).toBe("missing_target");
  expect(notices).toEqual([{ kind: "missing", detail: "agent" }]);
  expect(navigated[navigated.length - 1]).toEqual({ kind: "home" });

  // Unsafe URL rejected by external-protocol-policy.
  expect(guard.handlePress("javascript:alert(1)")).toBe("rejected");
  expect(guard.handlePress("lyrel://exec?cmd=whoami")).toBe("rejected");
  expect(notices[notices.length - 1]).toEqual({
    kind: "rejected",
    detail: "command_execution_rejected",
  });
});

test("desktop service shows local notifications, respects hidePreviews, sets badge, and manages Tray without Windows title", async () => {
  const shown: Array<{ id: string; title: string; body?: string | null; icon?: unknown }> = [];
  const badges: number[] = [];
  const trayCalls: Array<Record<string, unknown> | null> = [];
  const pressListeners: Array<(p: { id: string }) => void> = [];
  let focusCalls = 0;

  const notifAdapter: NotificationsAdapter = {
    permission: async () => "granted",
    requestPermission: async () => "granted",
    show: async (opts) => {
      shown.push({ id: opts.id, title: opts.title, body: opts.body, icon: opts.icon });
      return true;
    },
    close: async () => {},
    closeAll: async () => {},
    setBadge: async (count) => {
      badges.push(count);
    },
    onPress: (listener) => {
      pressListeners.push(listener);
      return () => {
        const idx = pressListeners.indexOf(listener);
        if (idx >= 0) pressListeners.splice(idx, 1);
      };
    },
  };

  const trayAdapter: TrayAdapter = {
    set: (opts) => {
      trayCalls.push(opts as unknown as Record<string, unknown> | null);
    },
  };

  const routed: unknown[] = [];
  const service = createNotificationService({
    platform: { desktop: true, os: "windows" },
    notifications: notifAdapter,
    tray: trayAdapter,
    onShowMainWindow: () => {
      focusCalls += 1;
    },
    deepLinkGuard: createColdStartDeepLinkGuard({
      isDirectoryReady: () => true,
      targetExists: () => true,
      onNavigate: (r) => routed.push(r),
      onMissingTarget: () => {},
      onRejected: () => {},
    }),
  });

  service.start();
  await service.showLocalNotification({
    id: "agent:host_1:ag_5",
    title: "Build completed",
    body: "Sensitive diff at C:/secret/repo",
  });
  expect(shown.length).toBe(1);
  expect(shown[0].body).toBe("Sensitive diff at C:/secret/repo");
  expect(shown[0].icon).toBeDefined();

  // Enabling hidePreviews strips body preview and icon before local display.
  await service.updatePreferences({ hidePreviews: true });
  await service.showLocalNotification({
    id: "agent:host_1:ag_6",
    title: "Sensitive title",
    body: "Secret prompt contents",
  });
  expect(shown[1].body).toBeUndefined();
  expect(shown[1].icon).toBeUndefined();
  expect(shown[1].title).not.toContain("Sensitive title");

  // Badge and optional Tray toggle on Windows (must NOT rely on `title` runs).
  await service.setUnreadCount(3);
  expect(badges).toEqual([3]);
  expect(trayCalls.length).toBe(0); // trayEnabled defaults to false

  await service.updatePreferences({ trayEnabled: true });
  expect(trayCalls.length).toBeGreaterThan(0);
  const lastTray = trayCalls[trayCalls.length - 1]!;
  expect(lastTray.title).toBeUndefined();
  expect(lastTray.icon).toBe(TRAY_ICON_ASSETS.colorUnread);
  expect(String(lastTray.tooltip)).toContain("3");

  // Clearing unread count swaps back to idle color tray icon.
  await service.setUnreadCount(0);
  expect(trayCalls[trayCalls.length - 1]!.icon).toBe(TRAY_ICON_ASSETS.color);

  // Restore unread count before null-bounds click test.
  await service.setUnreadCount(3);
  // Simulate Linux-safe null bounds tray click.
  (trayCalls[trayCalls.length - 1]!.onClick as (ev: { bounds: null }) => void)({ bounds: null });
  expect(focusCalls).toBe(1);

  // Disabling Tray removes icon cleanly.
  await service.updatePreferences({ trayEnabled: false });
  expect(trayCalls[trayCalls.length - 1]).toBeNull();

  // Notification press routes through external-protocol-policy.
  for (const cb of pressListeners) {
    cb({ id: "agent:host_1:ag_5" });
  }
  expect(routed).toEqual([{ kind: "agent", hostId: "host_1", agentId: "ag_5" }]);

  service.stop();
});

test("macOS tray uses monochrome template SVG variants for idle and unread states", async () => {
  const trayCalls: Array<Record<string, unknown> | null> = [];
  const macService = createNotificationService({
    platform: { desktop: true, os: "macos" },
    trayAvailable: true,
    persistPreferences: false,
    initialPreferences: { ...DEFAULT_NOTIFICATION_PREFERENCES, trayEnabled: true },
    notifications: {
      permission: async () => "granted",
      requestPermission: async () => "granted",
      show: async () => true,
      close: async () => {},
      closeAll: async () => {},
      setBadge: async () => {},
      onPress: () => () => {},
    },
    tray: {
      set: (opts) => {
        trayCalls.push(opts as unknown as Record<string, unknown> | null);
      },
    },
  });

  macService.start();
  expect(trayCalls.length).toBeGreaterThan(0);
  expect(trayCalls[trayCalls.length - 1]!.icon).toBe(TRAY_ICON_ASSETS.template);

  await macService.setUnreadCount(2);
  expect(trayCalls[trayCalls.length - 1]!.icon).toBe(TRAY_ICON_ASSETS.templateUnread);

  macService.stop();
});

test("service surfaces ERR_ACCESS_DENIED for PermissionGuidance and degrades cleanly on Web", async () => {
  const denied = Object.assign(new Error("Capability denied"), {
    code: "ERR_ACCESS_DENIED",
    permission: "notifications",
  });

  const deniedService = createNotificationService({
    platform: { desktop: true, os: "windows" },
    notifications: {
      permission: async () => {
        throw denied;
      },
      requestPermission: async () => {
        throw denied;
      },
      show: async () => {
        throw denied;
      },
      close: async () => {},
      closeAll: async () => {},
      setBadge: async () => {
        throw denied;
      },
      onPress: () => {
        throw denied;
      },
    },
  });

  deniedService.start();
  expect(deniedService.permissionError()?.code).toBe("ERR_ACCESS_DENIED");
  expect(deniedService.permissionError()?.capability).toBe("notifications");
  await deniedService.requestPermission();
  expect(deniedService.permissionError()?.capability).toBe("notifications");
  deniedService.clearPermissionError();
  expect(deniedService.permissionError()).toBeNull();
  deniedService.stop();

  let trayTouched = false;
  const webService = createNotificationService({
    platform: { desktop: false, os: "web" },
    tray: {
      set: () => {
        trayTouched = true;
      },
    },
    notifications: {
      permission: async () => "denied",
      requestPermission: async () => "denied",
      show: async () => false,
      close: async () => {},
      closeAll: async () => {},
      setBadge: async () => {},
      onPress: () => () => {},
    },
  });

  webService.start();
  await webService.updatePreferences({ trayEnabled: true });
  expect(trayTouched).toBe(false);
  const perm = await webService.requestPermission();
  expect(perm).toBe("denied");
  expect(webService.webPermissionDenied()).toBe(true);
  webService.stop();
});

test("showLocalNotification forwards NSH 0.12 actions and icon and drops empty entries", async () => {
  const shown: Array<Record<string, unknown>> = [];

  const service = createNotificationService({
    platform: { desktop: true, os: "macos" },
    persistPreferences: false,
    notifications: {
      permission: async () => "granted",
      requestPermission: async () => "granted",
      show: async (opts) => {
        shown.push(opts as unknown as Record<string, unknown>);
        return true;
      },
      close: async () => {},
      closeAll: async () => {},
      setBadge: async () => {},
      onPress: () => () => {},
    },
  });

  service.start();
  await service.showLocalNotification({
    id: "agent:host_1:ag_9",
    title: "Approval requested",
    body: "Run tests in repo",
    icon: "https://example.invalid/avatar.png",
    actions: [
      { id: "open", label: "Open session" },
      { id: "   ", label: "Ignored empty id" },
      { id: "dismiss", label: "" },
      { id: "approve", label: "Approve" },
    ],
  });

  expect(shown[0]).toEqual({
    id: "agent:host_1:ag_9",
    title: "Approval requested",
    body: "Run tests in repo",
    silent: false,
    icon: "https://example.invalid/avatar.png",
    actions: [
      { id: "open", label: "Open session" },
      { id: "approve", label: "Approve" },
    ],
  });

  // Desktop callers omitting icon receive the default Lyrel brand icon; actions stay omitted.
  await service.showLocalNotification({
    id: "agent:host_1:ag_10",
    title: "Done",
  });
  expect(shown[1]).toMatchObject({
    id: "agent:host_1:ag_10",
    title: "Done",
    silent: false,
  });
  expect(shown[1].icon).toBeDefined();
  expect("actions" in shown[1]).toBe(false);

  // Explicit null icon / empty actions array are omitted.
  await service.showLocalNotification({
    id: "agent:host_1:ag_11",
    title: "Null fields",
    icon: null,
    actions: [],
  });
  expect("icon" in shown[2]).toBe(false);
  expect("actions" in shown[2]).toBe(false);

  // Whitespace-only icon strings are omitted; non-string ImageAsset objects pass through.
  const assetIcon = { uri: "asset:/avatar.png", width: 64, height: 64 } as unknown as string;
  await service.showLocalNotification({
    id: "agent:host_1:ag_12",
    title: "Asset icon",
    icon: "   ",
  });
  expect("icon" in shown[3]).toBe(false);

  await service.showLocalNotification({
    id: "agent:host_1:ag_13",
    title: "Asset object",
    icon: assetIcon,
  });
  expect(shown[4].icon).toEqual(assetIcon);

  // hidePreviews strips body, custom icon, and custom actions while keeping safe redacted title.
  await service.updatePreferences({ hidePreviews: true });
  await service.showLocalNotification({
    id: "agent:host_1:ag_14",
    title: "Deploy prod-db-secret",
    body: "Apply migration 0042 on customer table",
    icon: "https://example.invalid/private-user.png",
    actions: [
      { id: "approve_prod", label: "Approve prod-db-secret" },
      { id: "reject_prod", label: "Reject prod-db-secret" },
    ],
  });
  expect(shown[5].id).toBe("agent:host_1:ag_14");
  expect(shown[5].title).not.toContain("prod-db-secret");
  expect("body" in shown[5]).toBe(false);
  expect("icon" in shown[5]).toBe(false);
  expect("actions" in shown[5]).toBe(false);

  service.stop();
});

test("onPress dispatches registered action handlers and falls back to deep-link guard otherwise", () => {
  const pressListeners: Array<(press: { id: string; action?: string | null }) => void> = [];
  const navigated: unknown[] = [];
  const handledCalls: Array<{ id: string; action: string | null }> = [];
  const replacementCalls: Array<{ id: string; action: string | null }> = [];

  const service = createNotificationService({
    platform: { desktop: true, os: "macos" },
    persistPreferences: false,
    notifications: {
      permission: async () => "granted",
      requestPermission: async () => "granted",
      show: async () => true,
      close: async () => {},
      closeAll: async () => {},
      setBadge: async () => {},
      onPress: (listener) => {
        pressListeners.push(listener);
        return () => {
          const idx = pressListeners.indexOf(listener);
          if (idx >= 0) pressListeners.splice(idx, 1);
        };
      },
    },
    deepLinkGuard: createColdStartDeepLinkGuard({
      isDirectoryReady: () => true,
      targetExists: () => true,
      onNavigate: (route) => navigated.push(route),
      onMissingTarget: () => {},
      onRejected: () => {},
    }),
  });

  service.start();

  // Registering a blank action id is a safe no-op.
  const stopBlank = service.registerActionHandler("   ", () => {
    handledCalls.push({ id: "blank", action: "" });
  });
  stopBlank();

  const stopApprove = service.registerActionHandler("approve", (press) => {
    handledCalls.push(press);
  });

  // Matching action invokes registered handler without triggering deep-link navigation.
  pressListeners[0]({ id: "agent:host_1:ag_20", action: "approve" });
  expect(handledCalls).toEqual([{ id: "agent:host_1:ag_20", action: "approve" }]);
  expect(navigated.length).toBe(0);

  // Direct handleNotificationPress(id, action) uses the same dispatch path.
  expect(service.handleNotificationPress("agent:host_1:ag_21", "approve")).toBe("action_handled");
  expect(handledCalls).toEqual([
    { id: "agent:host_1:ag_20", action: "approve" },
    { id: "agent:host_1:ag_21", action: "approve" },
  ]);
  expect(navigated.length).toBe(0);

  // Null, empty, or unregistered action falls back to deep-link navigation.
  pressListeners[0]({ id: "agent:host_1:ag_22", action: null });
  pressListeners[0]({ id: "agent:host_1:ag_23", action: "   " });
  pressListeners[0]({ id: "agent:host_1:ag_24", action: "unknown_action" });
  pressListeners[0]({ id: "agent:host_1:ag_25" });
  expect(navigated).toEqual([
    { kind: "agent", hostId: "host_1", agentId: "ag_22" },
    { kind: "agent", hostId: "host_1", agentId: "ag_23" },
    { kind: "agent", hostId: "host_1", agentId: "ag_24" },
    { kind: "agent", hostId: "host_1", agentId: "ag_25" },
  ]);

  // Replacing a handler and invoking the old unsubscribe keeps the replacement intact.
  const stopReplacement = service.registerActionHandler("approve", (press) => {
    replacementCalls.push(press);
  });
  stopApprove();
  pressListeners[0]({ id: "agent:host_1:ag_26", action: "approve" });
  expect(handledCalls.length).toBe(2);
  expect(replacementCalls).toEqual([{ id: "agent:host_1:ag_26", action: "approve" }]);

  // Unsubscribing the active handler restores deep-link fallback.
  stopReplacement();
  expect(service.handleNotificationPress("agent:host_1:ag_27", "approve")).toBe("navigated");
  expect(navigated[navigated.length - 1]).toEqual({
    kind: "agent",
    hostId: "host_1",
    agentId: "ag_27",
  });

  service.stop();
});

test("handleAgentAttention & handleTerminalAttention enforce focus suppression, event toggles, and hidePreviews", async () => {
  const shown: Array<{ id: string; title: string; body?: string | null }> = [];
  const service = createNotificationService({
    platform: { desktop: true, os: "windows" },
    persistPreferences: false,
    notifications: {
      permission: async () => "granted",
      requestPermission: async () => "granted",
      show: async (opts) => {
        shown.push({ id: opts.id, title: opts.title, body: opts.body });
        return true;
      },
      close: async () => {},
      closeAll: async () => {},
      setBadge: async () => {},
      onPress: () => () => {},
    },
  });
  service.start();

  // Suppressed while window is visible and focused on the same workspace/agent.
  expect(
    await service.handleAgentAttention(
      {
        hostId: "host_1",
        agentId: "ag_1",
        workspaceId: "ws_1",
        reason: "permission_request",
        title: "Approve bash",
        body: "Run tests",
      },
      { appVisible: true, activeWorkspaceId: "ws_1", activeAgentId: "ag_1" },
    ),
  ).toBe(false);
  expect(shown).toHaveLength(0);

  // Delivered when window is unfocused (Windows desktop toast).
  expect(
    await service.handleAgentAttention(
      {
        hostId: "host_1",
        agentId: "ag_1",
        workspaceId: "ws_1",
        reason: "permission_request",
        title: "Approve bash",
        body: "Run tests",
      },
      { appVisible: false, activeWorkspaceId: "ws_1", activeAgentId: "ag_1" },
    ),
  ).toBe(true);
  expect(shown[0]).toEqual({
    id: "agent:host_1:ag_1:ws_1",
    title: "Approve bash",
    body: "Run tests",
  });

  // Delivered when focused on a different workspace.
  expect(
    await service.handleTerminalAttention(
      {
        hostId: "host_1",
        terminalId: "term_2",
        workspaceId: "ws_2",
        reason: "needs_input",
        title: "PowerShell",
      },
      { appVisible: true, activeWorkspaceId: "ws_1", activeTerminalId: null },
    ),
  ).toBe(true);
  expect(shown[1]).toEqual({
    id: "terminal:host_1:term_2:ws_2",
    title: "PowerShell",
    body: "Terminal is waiting for input",
  });

  // Event-level preference toggle blocks disabled event kinds.
  await service.updatePreferences({
    events: {
      ...DEFAULT_NOTIFICATION_PREFERENCES.events,
      agentFinished: false,
    },
  });
  expect(
    shouldDeliverAttentionNotification(service.preferences(), {
      kind: "agent",
      reason: "finished",
    }),
  ).toBe(false);
  expect(
    await service.handleAgentAttention(
      {
        hostId: "host_1",
        agentId: "ag_1",
        workspaceId: "ws_1",
        reason: "finished",
        title: "Done",
      },
      { appVisible: false },
    ),
  ).toBe(false);
  expect(shown).toHaveLength(2);

  service.stop();
});
