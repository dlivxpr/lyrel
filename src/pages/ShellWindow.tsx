import { cleanup, computed, effect, lifecycle, platform, signal, untracked, View, windowSize, type JSX, type Point } from "nsh";
import { HostRuntime } from "lyrel-native";
import { Application, focusedWindow, isAvailable as desktopAvailable, Menu, Window } from "nsh/desktop";
import { t } from "nsh/i18n";
import { Head } from "nsh/web";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  AppShell,
  getActiveDockRef,
  openDesktopRouteWindow,
  registerShellCommands,
} from "../components/AppShell";
import {
  directoryInitialSyncSettled,
  hasHydratedWorkspaces,
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  startDirectorySync,
  workspacesMirror,
} from "../components/directory_state";
import { MobileShell } from "../components/MobileShell";
import { AddProjectDialog } from "../composer/ProjectWorkspaceDialogs";
import {
  closeOnboarding,
  hydrateOnboardingState,
  launchOnboardingIfReady,
  onboardingOpen,
  onboardingReopened,
  onboardingState,
  OnboardingWizard,
} from "../onboarding";
import { activateSignedExtensions } from "../plugins/extensions_runtime";
import { requestOpenPluginPanel, startPluginHostSync } from "../plugins/host_sync";
import {
  createColdStartDeepLinkGuard,
  createNotificationService,
  createPresenceReporter,
  getAppNotificationService,
  resolveDeviceType,
  setAppNotificationService,
} from "../notifications";
import {
  currentRoute,
  evaluateOpenFiles,
  evaluateSecondInstance,
  formatRouteTitle,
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
  saveWindowBounds,
  setShellStatusBanner,
} from "../store";
import { ensureLocalDesktopDaemon } from "../runtime/localDaemonBootstrap";
import { hydrateShortcutOverrides } from "../store/shortcuts_store";
import { GalleryPage } from "./GalleryPage";
import { SettingsPage } from "./SettingsPage";

function buildAppMenu() {
  const macAppMenu =
    platform.os === "macos"
      ? [
        {
          label: "Lyrel",
          submenu: [
            { role: "about" as const },
            { type: "separator" as const },
            commandBus.menuItem(COMMAND_IDS.navSettings),
            { type: "separator" as const },
            { role: "hide" as const },
            { role: "hideOthers" as const },
            { role: "showAll" as const },
            { type: "separator" as const },
            { role: "quit" as const },
          ],
        },
      ]
      : [];
  const editMenu = {
    label: t("shell.menu.edit"),
    submenu: [
      { role: "undo" as const },
      { role: "redo" as const },
      { type: "separator" as const },
      { role: "cut" as const },
      { role: "copy" as const },
      { role: "paste" as const },
      { role: "selectAll" as const },
    ],
  };
  const windowMenu = [
    {
      label: t("shell.menu.window"),
      submenu: [
        { role: "minimize" as const },
        { role: "zoom" as const },
        { type: "separator" as const },
        platform.os === "macos"
          ? { role: "close" as const }
          : { label: t("shell.menu.closeWindow"), onSelect: () => focusedWindow()?.close() },
      ],
    },
  ];
  return [
    ...macAppMenu,
    {
      label: t("shell.menu.file"),
      submenu: [
        commandBus.menuItem(COMMAND_IDS.workspaceNew),
        isMultiWindowSupported() ? commandBus.menuItem(COMMAND_IDS.workspaceOpenFolder) : null,
        isMultiWindowSupported() ? commandBus.menuItem(COMMAND_IDS.windowNew) : null,
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.navSettings),
      ],
    },
    editMenu,
    {
      label: t("shell.menu.view"),
      submenu: [
        commandBus.menuItem(COMMAND_IDS.commandCenterOpen),
        { label: t("shell.menu.toggleFullScreen"), role: "toggleFullScreen" as const },
        commandBus.menuItem(COMMAND_IDS.focusModeToggle),
        commandBus.menuItem(COMMAND_IDS.sidebarToggle),
        commandBus.menuItem(COMMAND_IDS.sidebarToggleHostBadges),
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.sidebarSortLastPrompt),
        commandBus.menuItem(COMMAND_IDS.sidebarSortUpdated),
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.dockSplitSide),
        commandBus.menuItem(COMMAND_IDS.dockToggleZoom),
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.navSchedules),
        commandBus.menuItem(COMMAND_IDS.navGallery),
        commandBus.menuItem(COMMAND_IDS.themeToggle),
        commandBus.menuItem(COMMAND_IDS.localeToggle),
      ],
    },
    ...windowMenu,
    { label: t("shortcutsV23.helpMenu"), submenu: [commandBus.menuItem(COMMAND_IDS.keyboardShortcuts)] },
  ];
}

function buildDockMenu() {
  return [
    commandBus.menuItem(COMMAND_IDS.workspaceNew),
    commandBus.menuItem(COMMAND_IDS.navSettings),
  ];
}

function renderRouteWindow(route: AppRoute): JSX.Element {
  return (
    <AppShell
      windowRoute={route}
      renderSettings={() => <SettingsPage />}
      renderGallery={() => <GalleryPage />}
      onOpenWindowRoute={(nextRoute, placement) =>
        openDesktopRouteWindow(nextRoute, renderRouteWindow, placement)
      }
    />
  );
}

/**
 * Root shell scene mounted inside `<Window id="main">`.
 * Keeps `App.tsx` ultra-thin while registering the single command bus,
 * bidirectional `UrlScheme` sync, native app `Menu`, `singleInstance`
 * `secondInstance` / `openFiles` handlers, and `HostRuntime` mirror sync.
 */
export function RootShell(): JSX.Element {
  const openRouteWindow = (
    route: AppRoute,
    placement?: { origin?: Point; defaultPosition?: "center" },
  ) => {
    if (!openDesktopRouteWindow(route, renderRouteWindow, placement)) {
      navigate(route);
    }
  };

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
        openRouteWindow(action.route);
        return;
      case "pair-invite":
        recordPendingExternalAction(action);
        setShellStatusBanner(t("externalProtocol.pairInviteQueued"));
        openRouteWindow({ kind: "settings", section: "devices" });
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

  // Component body runs once: register shell wiring & clean up on unmount (never inside `effect`).
  void hydrateShellConfig();
  void hydrateAppearanceConfig();
  void hydrateShortcutOverrides();
  const stopCommands = registerShellCommands({
    dockRef: getActiveDockRef,
    openWindowRoute: (route) => openRouteWindow(route),
  });
  const stopRouter = installRouterUrlSync(
    (deepRoute) => {
      if (isMultiWindowSupported() && deepRoute.kind !== "home") {
        openRouteWindow(deepRoute);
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
        openRouteWindow(targetRoute);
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
  const onboardingProjectPickerOpen = signal(false);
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
    // Activate installed signed client extensions once at app root (fail-open, SPC-11).
    void activateSignedExtensions().catch(() => { });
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
      openRouteWindow({ kind: "plugin", pluginId, screenId, query }),
    onOpenPanel: (pluginId, panelId, params) =>
      requestOpenPluginPanel(pluginId, panelId, params),
  });

  void startDirectorySync().then((stop) => {
    if (disposed) {
      stop();
    } else {
      stopDir = stop;
    }
  });

  const stops: Array<() => void> = [];
  if (desktopAvailable || platform.idiom === "pad") {
    // Register synchronously before/on the initial window frame so Windows `0.12.0` (#8782)
    // shows the menu bar immediately; iPad also exposes the main menu / shortcut list.
    // Keep it reactive to locale and checked-state signals (STD-10).
    let initialAppMenu = true;
    Menu.setApplicationMenu(untracked(buildAppMenu));
    effect(() => {
      const items = buildAppMenu();
      if (initialAppMenu) {
        initialAppMenu = false;
        return;
      }
      Menu.setApplicationMenu(items);
    });
  }
  if (desktopAvailable) {
    effect(() => {
      Menu.setDockMenu(buildDockMenu());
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
    for (const stop of stops) stop();
  });

  const useDesktopShell = computed(() => platform.desktop && windowSize().width >= 600);

  return (
    <View class="flex-1">
      <Head title={formatRouteTitle(currentRoute())} />
      {() =>
        useDesktopShell() ? (
          <AppShell
            renderSettings={() => <SettingsPage />}
            renderGallery={() => <GalleryPage />}
            onOpenWindowRoute={openRouteWindow}
          />
        ) : (
          <MobileShell
            renderSettings={() => <SettingsPage />}
            renderGallery={() => <GalleryPage />}
          />
        )
      }
      {() =>
        onboardingOpen() ? (
          <OnboardingWizard
            open={onboardingOpen()}
            reopened={onboardingReopened()}
            initialStep={untracked(() => onboardingReopened() ? 0 : onboardingState().currentStep)}
            onOpenChange={(open) => {
              if (!open) closeOnboarding();
            }}
            onAddProject={hostsMirror().some((host) => host.state === "connected")
              ? () => onboardingProjectPickerOpen.set(true)
              : undefined}
          />
        ) : null
      }
      {() => onboardingProjectPickerOpen() ? (
        <AddProjectDialog
          open
          hosts={hostsMirror().map((host) => ({ hostId: host.hostId, label: host.label, connected: host.state === "connected" }))}
          initialHostId={hostsMirror().find((host) => host.state === "connected")?.hostId}
          getApi={() => {
            const host = hostsMirror().find((item) => item.state === "connected");
            return host ? HostRuntime.getApi(host.hostId) : null;
          }}
          getApiForHost={(id) => HostRuntime.getApi(id)}
          disposeApi
          onOpenChange={onboardingProjectPickerOpen.set}
          onProjectAdded={() => void refreshDirectoryMirror()}
        />
      ) : null}
    </View>
  );
}

export { saveWindowBounds };
