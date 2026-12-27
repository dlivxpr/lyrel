import { cleanup, platform, View, type JSX, type Point } from "nsh";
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
import { startDirectorySync } from "../components/directory_state";
import { MobileShell } from "../components/MobileShell";
import {
  currentRoute,
  formatRouteTitle,
  installRouterUrlSync,
  isMultiWindowSupported,
  navigate,
  parseLaunchTarget,
  type AppRoute,
} from "../router";
import { hydrateShellConfig, saveWindowBounds } from "../store";
import { GalleryPage } from "./GalleryPage";
import { SettingsPage } from "./SettingsPage";

function buildAppMenu() {
  return [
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

  // Component body runs once: register shell wiring & clean up on unmount (never inside `effect`).
  void hydrateShellConfig();
  const stopCommands = registerShellCommands({
    dockRef: getActiveDockRef,
    openWindowRoute: (route) => openRouteWindow(route),
  });
  const stopRouter = installRouterUrlSync((deepRoute) => {
    if (isMultiWindowSupported() && deepRoute.kind !== "home") {
      openRouteWindow(deepRoute);
    } else {
      navigate(deepRoute, { skipUrlSync: true });
    }
  });

  let stopDir: (() => void) | null = null;
  let disposed = false;
  void startDirectorySync().then((stop) => {
    if (disposed) {
      stop();
    } else {
      stopDir = stop;
    }
  });

  const stops: Array<() => void> = [];
  if (desktopAvailable) {
    Menu.setApplicationMenu(buildAppMenu());

    stops.push(
      Application.on("secondInstance", ({ args }) => {
        const target = parseLaunchTarget(args);
        if (target) {
          openRouteWindow(target);
        } else {
          Window.get("main")?.focus();
        }
      }),
    );

    stops.push(
      Application.on("openFiles", ({ paths }) => {
        const first = paths[0];
        if (!first) return;
        const target = parseLaunchTarget(paths);
        if (target) {
          openRouteWindow(target);
        } else {
          openRouteWindow({ kind: "home" });
        }
      }),
    );
  }

  cleanup(() => {
    disposed = true;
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
    </View>
  );
}

export { saveWindowBounds };
