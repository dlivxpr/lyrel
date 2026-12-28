import { cleanup, effect, lifecycle, platform, View, type JSX, type Point } from "nsh";
import { Application, isAvailable as desktopAvailable, Menu, Window } from "nsh/desktop";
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
  projectsMirror,
  startDirectorySync,
} from "../components/directory_state";
import { MobileShell } from "../components/MobileShell";
import {
  closeOnboarding,
  dismissOnboardingIfProjectsHydrated,
  hydrateOnboardingOnLaunch,
  onboardingOpen,
  onboardingReopened,
  OnboardingWizard,
} from "../onboarding";
import { activateSignedExtensions } from "../plugins/extensions_runtime";
import {
  createColdStartDeepLinkGuard,
  createNotificationService,
  createPresenceReporter,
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
  const windowMenu =
    platform.os === "macos"
      ? [
          {
            label: t("shell.menu.window"),
            submenu: [
              { role: "minimize" as const },
              { role: "zoom" as const },
              { type: "separator" as const },
              { role: "close" as const },
            ],
          },
        ]
      : [];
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
  queueMicrotask(() => {
    if (disposed) return;
    notificationService.start();
    void notificationService.hydrate();
    // Check persisted onboarding state respecting mobile & existing-projects gate (DIV-001).
    void hydrateOnboardingOnLaunch({
      hasProjects: projectsMirror().length > 0,
      isMobile: platform.os === "ios" || platform.os === "android",
    });
    void ensureLocalDesktopDaemon();
    // Activate installed signed client extensions once at app root (fail-open, SPC-11).
    void activateSignedExtensions().catch(() => {});
  });

  // Flush any queued cold-start notification route as soon as Directory initial sync settles.
  effect(() => {
    const settled = directoryInitialSyncSettled();
    const hasProjects = projectsMirror().length > 0;
    if (settled) {
      queueMicrotask(() => {
        if (!disposed) {
          deepLinkGuard.flushIfReady();
          dismissOnboardingIfProjectsHydrated(hasProjects);
        }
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

  void startDirectorySync().then((stop) => {
    if (disposed) {
      stop();
    } else {
      stopDir = stop;
    }
  });

  const stops: Array<() => void> = [];
  if (desktopAvailable) {
    // Keep native application & Dock menus reactive to locale and checked-state signals (STD-10).
    effect(() => {
      Menu.setApplicationMenu(buildAppMenu());
    });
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
    notificationService.stop();
    stopCommands();
    stopRouter();
    stopDir?.();
    for (const stop of stops) stop();
  });

  return (
    <View class="flex-1">
      <Head title={formatRouteTitle(currentRoute())} />
      {() =>
        platform.desktop ? (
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
            onOpenChange={(open) => {
              if (!open) closeOnboarding();
            }}
          />
        ) : null
      }
    </View>
  );
}

export { saveWindowBounds };
