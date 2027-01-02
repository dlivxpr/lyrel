import { cleanup, effect, lifecycle, platform, signal, untracked } from "nsh";
import { Application, isAvailable as desktopAvailable, Menu, Window } from "nsh/desktop";
import { t } from "nsh/i18n";
import { applyScriptStatusUpdate } from "../automation/scripts/store";
import {
  createColdStartDeepLinkGuard,
  createNotificationService,
  createPresenceReporter,
  getAppNotificationService,
  resolveDeviceType,
  setAppNotificationService,
} from "../notifications";
import { hydrateOnboardingState, launchOnboardingIfReady } from "../onboarding";
import { activateSignedExtensions } from "../plugins/extensions_runtime";
import { requestOpenPluginPanel, startPluginHostSync } from "../plugins/host_sync";
import {
  currentRoute,
  evaluateOpenFiles,
  evaluateSecondInstance,
  installRouterUrlSync,
  isMultiWindowSupported,
  navigate,
  recordPendingExternalAction,
  type AppRoute,
  type ExternalProtocolDecision,
} from "../router";
import {
  hydrateAppearanceConfig,
  hydrateShellConfig,
  setShellStatusBanner,
} from "../store";
import { hydrateShortcutOverrides } from "../store/shortcuts_store";
import { startWorkspaceAttentionSync } from "../store/workspace_attention_store";
import {
  directoryInitialSyncSettled,
  hasHydratedWorkspaces,
  hostsMirror,
  projectsMirror,
  startWorkspaceCatalogSync,
  workspacesMirror,
} from "../store/workspace_catalog_store";
import { createHostUsageClient } from "../usage/api";
import {
  applyUsageStreamEvent,
  syncHostUsage,
  usageLoading,
  usageReports,
} from "../usage/store";
import { ensureLocalDesktopDaemon } from "./localDaemonBootstrap";

export interface AppBootstrapDeps {
  openRouteWindow: (route: AppRoute) => void;
  registerCommands: () => () => void;
  buildAppMenu: () => Parameters<typeof Menu.setApplicationMenu>[0];
  buildDockMenu: () => Parameters<typeof Menu.setDockMenu>[0];
}

/**
 * Wires root-window startup hydration, local **Daemon** bootstrap, catalog &
 * attention sync, signed **Plugin** activation & host sync, notifications,
 * cold-start deep links, presence reporting, external protocol routing, and
 * reactive native desktop/Dock menus. Must be invoked synchronously inside the
 * root component body so `effect` and `cleanup` bind to the root owner.
 */
export function startAppBootstrap(deps: AppBootstrapDeps): void {
  const handleExternalDecision = (decision: ExternalProtocolDecision) => {
    if (!decision.allowed) {
      if (decision.reason === "empty") {
        Window.get("main")?.focus();
      } else {
        setShellStatusBanner(
          t("externalProtocol.rejectedNotice", { reason: decision.reason }),
        );
        Window.get("main")?.focus();
      }
      return;
    }

    const { action } = decision;
    switch (action.kind) {
      case "navigate":
        deps.openRouteWindow(action.route);
        return;
      case "pair-invite":
        recordPendingExternalAction(action);
        setShellStatusBanner(t("externalProtocol.pairInviteQueued"));
        deps.openRouteWindow({ kind: "settings", section: "devices" });
        return;
      case "open-project":
        recordPendingExternalAction(action);
        setShellStatusBanner(
          t("externalProtocol.openProjectQueued", { path: action.dirPath }),
        );
        Window.get("main")?.focus();
        return;
    }
  };

  void hydrateShellConfig();
  void hydrateAppearanceConfig();
  void hydrateShortcutOverrides();
  const stopCommands = deps.registerCommands();
  const stopRouter = installRouterUrlSync(
    (deepRoute) => {
      if (isMultiWindowSupported() && deepRoute.kind !== "home") {
        deps.openRouteWindow(deepRoute);
      } else {
        navigate(deepRoute, { skipUrlSync: true });
      }
    },
    (decision) => handleExternalDecision(decision),
  );

  let stopDir: (() => void) | null = null;
  let disposed = false;

  const deepLinkGuard = createColdStartDeepLinkGuard({
    onNavigate: (targetRoute) => {
      if (isMultiWindowSupported() && targetRoute.kind !== "home") {
        deps.openRouteWindow(targetRoute);
      } else {
        navigate(targetRoute);
      }
    },
    onMissingTarget: () => {
      setShellStatusBanner(t("notifications.missingTargetNotice"));
    },
    onRejected: (reason) => {
      setShellStatusBanner(t("notifications.rejectedTargetNotice", { reason }));
    },
    onPairInvite: (rawUrl) => {
      handleExternalDecision({
        allowed: true,
        action: {
          kind: "pair-invite",
          scheme: rawUrl.toLowerCase().startsWith("paseo://") ? "paseo" : "lyrel",
          rawUrl,
          source: rawUrl.toLowerCase().startsWith("paseo://") ? "paseo-compat" : "lyrel-url",
        },
      });
    },
  });

  const notificationService = createNotificationService({
    deepLinkGuard,
    onShowMainWindow: () => {
      const win = Window.get("main");
      win?.show();
      win?.focus();
    },
  });
  setAppNotificationService(notificationService);
  const activeNotificationService = getAppNotificationService();
  let stopAttentionListeners: (() => void) | null = null;
  const onboardingHydrated = signal(false);
  let onboardingAutoOpened = false;

  queueMicrotask(() => {
    if (disposed) return;
    activeNotificationService.start();
    void activeNotificationService.hydrate();
    stopAttentionListeners = activeNotificationService.subscribeHostAttention({
      getContext: () => {
        const route = currentRoute();
        return {
          appVisible: lifecycle() === "active",
          activeWorkspaceId:
            route.kind === "workspace" || route.kind === "agent" || route.kind === "terminal"
              ? (route.workspaceId ?? null)
              : null,
          activeAgentId: route.kind === "agent" ? route.agentId : null,
          activeTerminalId: route.kind === "terminal" ? (route.terminalId ?? null) : null,
        };
      },
    });
    void hydrateOnboardingState().then(() => {
      if (!disposed) onboardingHydrated.set(true);
    });
    void ensureLocalDesktopDaemon();
    // Activate installed signed client extensions once at app root (fail-open).
    void activateSignedExtensions().catch(() => {});
  });

  effect(() => {
    const unreadTotal = workspacesMirror().filter(
      (ws) => Boolean(ws.unread || ws.attentionReason),
    ).length;
    queueMicrotask(() => {
      if (!disposed) {
        void activeNotificationService.setUnreadCount(unreadTotal);
      }
    });
  });

  effect(() => {
    if (!onboardingHydrated() || onboardingAutoOpened) return;
    onboardingAutoOpened = launchOnboardingIfReady({
      isConnected: hostsMirror().some((host) => host.state === "connected"),
      hasHydratedWorkspaces: hasHydratedWorkspaces(),
      hasProjects: projectsMirror().length > 0,
      isMobile: platform.os === "ios" || platform.os === "android",
    });
  });

  // Flush any queued cold-start notification route as soon as Directory initial sync settles.
  effect(() => {
    if (directoryInitialSyncSettled()) {
      queueMicrotask(() => {
        if (!disposed) deepLinkGuard.flushIfReady();
      });
    }
  });

  // Presence reporter is strictly fail-open and never gates `agent_stream` or rendering.
  const presenceReporter = createPresenceReporter({
    deviceType: resolveDeviceType({ desktop: platform.desktop, os: platform.os }),
  });
  presenceReporter.start();
  effect(() => {
    const route = currentRoute();
    presenceReporter.reportFocus({
      focusedAgentId: route.kind === "agent" ? route.agentId : null,
      focusedTerminalId: route.kind === "terminal" ? (route.terminalId ?? null) : null,
    });
    presenceReporter.reportActivity();
  });
  effect(() => {
    const state = lifecycle();
    presenceReporter.reportVisibility(state === "active");
    queueMicrotask(() => {
      if (!disposed) void presenceReporter.flushNow();
    });
  });
  effect(() => {
    const connectedIds = hostsMirror()
      .filter((h) => h.state === "connected")
      .map((h) => h.hostId)
      .join(",");
    if (!connectedIds) return;
    queueMicrotask(() => {
      if (!disposed) void presenceReporter.flushNow();
    });
  });

  const stopPluginHostSync = startPluginHostSync({
    onOpenScreen: (pluginId, screenId, query) =>
      deps.openRouteWindow({ kind: "plugin", pluginId, screenId, query }),
    onOpenPanel: (pluginId, panelId, params) =>
      requestOpenPluginPanel(pluginId, panelId, params),
  });

  const syncHostUsageSafe = (hostId: string) => {
    try {
      const { client, dispose } = createHostUsageClient(hostId);
      void syncHostUsage(client, { hostId }).finally(() => dispose());
    } catch {
      // Non-fatal: host may already be disposed during shutdown/tests.
    }
  };

  let stopAttentionSync: (() => void) | null = null;
  void startWorkspaceCatalogSync({
    onScriptStatusUpdate: (event) => applyScriptStatusUpdate(event),
    onUsageStreamEvent: (kind, detail) => applyUsageStreamEvent(kind, detail),
    onHostConnected: (hostId) => syncHostUsageSafe(hostId),
    onInitialConnectedHost: (hostId) => {
      if (usageReports().length === 0 && !usageLoading()) {
        syncHostUsageSafe(hostId);
      }
    },
  }).then((stop) => {
    if (disposed) {
      stop();
    } else {
      stopDir = stop;
    }
  });
  void startWorkspaceAttentionSync().then((stop) => {
    if (disposed) {
      stop();
    } else {
      stopAttentionSync = stop;
    }
  });

  const stops: Array<() => void> = [];
  if (desktopAvailable || platform.idiom === "pad") {
    // Register synchronously before/on the initial window frame so Windows `0.12.0` (#8782)
    // shows the menu bar immediately; iPad also exposes the main menu / shortcut list.
    // Keep it reactive to locale and checked-state signals.
    let initialAppMenu = true;
    Menu.setApplicationMenu(untracked(deps.buildAppMenu));
    effect(() => {
      const items = deps.buildAppMenu();
      if (initialAppMenu) {
        initialAppMenu = false;
        return;
      }
      Menu.setApplicationMenu(items);
    });
  }
  if (desktopAvailable) {
    effect(() => {
      Menu.setDockMenu(deps.buildDockMenu());
    });

    stops.push(
      Application.on("secondInstance", ({ args, cwd }) => {
        handleExternalDecision(evaluateSecondInstance(args, cwd));
      }),
    );

    stops.push(
      Application.on("openFiles", ({ paths }) => {
        handleExternalDecision(evaluateOpenFiles(paths));
      }),
    );
  }

  cleanup(() => {
    disposed = true;
    presenceReporter.stop();
    stopAttentionListeners?.();
    stopAttentionListeners = null;
    activeNotificationService.stop();
    stopPluginHostSync();
    stopCommands();
    stopRouter();
    stopDir?.();
    stopAttentionSync?.();
    for (const stop of stops) stop();
  });
}
