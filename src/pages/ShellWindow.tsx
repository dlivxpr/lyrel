import { computed, platform, signal, untracked, View, windowSize, type JSX, type Point } from "nsh";
import { HostRuntime } from "lyrel-native";
import { Head } from "nsh/web";
import { registerDesktopShellCommands } from "../actions/desktop_shell_commands";
import {
  AppShell,
  getActiveDockRef,
  getActiveShellShortcutTarget,
  openShellAddProjectDialog,
} from "../components/AppShell";
import { MobileShell } from "../components/MobileShell";
import { AddProjectDialog } from "../projects/AddProjectDialog";
import {
  closeOnboarding,
  onboardingOpen,
  onboardingReopened,
  onboardingState,
  OnboardingWizard,
} from "../onboarding";
import {
  currentRoute,
  formatRouteTitle,
  navigate,
  type AppRoute,
} from "../router";
import { startAppBootstrap } from "../runtime/app_bootstrap";
import { saveWindowBounds } from "../store";
import { openDesktopRouteWindow } from "../store/shell_navigation_store";
import { hostsMirror, refreshDirectoryMirror } from "../store/workspace_catalog_store";
import { buildAppMenu, buildDockMenu } from "./desktop_menus";
import { GalleryPage } from "./GalleryPage";
import { SettingsPage } from "./SettingsPage";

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
 * Keeps `App.tsx` ultra-thin and delegates startup/sync side effects to
 * `startAppBootstrap` and native menu construction to `desktop_menus`.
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

  startAppBootstrap({
    openRouteWindow: (route) => openRouteWindow(route),
    registerCommands: () =>
      registerDesktopShellCommands({
        dockRef: getActiveDockRef,
        openWindowRoute: (route) => openRouteWindow(route),
        shortcutTarget: getActiveShellShortcutTarget,
        openAddProject: openShellAddProjectDialog,
      }),
    buildAppMenu,
    buildDockMenu,
  });

  const onboardingProjectPickerOpen = signal(false);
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
