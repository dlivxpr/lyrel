import {
  cleanup,
  colorScheme,
  effect,
  locale,
  signal,
  Text,
  View,
  type JSX,
  type Point,
} from "nsh";
import { FileDialog, Window } from "nsh/desktop";
import { setLocale, t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import {
  COMMAND_IDS,
  commandBus,
  GLOBAL_NON_OVERLAY_WHEN,
} from "../actions";
import { SchedulesPage } from "../automation/schedules";
import {
  AddProjectDialog,
  focusActiveComposer,
  NewWorkspaceDialog,
} from "../composer";
import { PluginScreenHost } from "../plugins";
import {
  consumePendingExternalAction,
  currentRoute,
  formatDeepLink,
  formatRoutePath,
  formatRouteTitle,
  isMultiWindowSupported,
  navigate,
  pendingExternalAction,
  windowIdForRoute,
  type AppRoute,
} from "../router";
import {
  lastPopOutNotice,
  setCommandCenterOpen,
  setLastPopOutNotice,
  setShellStatusBanner,
  setShowHostBadges,
  setSidebarOpen,
  setSidebarSortMode,
  setThemePreset,
  shellStatusBanner,
  showHostBadges,
  sidebarOpen,
  toggleSidebar,
} from "../store";
import {
  Button,
  Icon,
  IconButton,
  ResizablePanel,
  ResizablePanelGroup,
  WindowDragBar,
  type DockAreaRef,
} from "../ui";
import { hydrateUsagePrefs, UsageModal } from "../usage";
import { DesktopRealtimeVoiceHost, voiceSessionStore } from "../voice";
import { CommandCenter } from "./CommandCenter";
import {
  findWorkspaceByIds,
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  selectedWorkspaceKey,
  setSelectedWorkspaceKey,
  workspacesMirror,
  type DirectoryWorkspaceView,
} from "./directory_state";
import { ImportSessionSheet } from "./ImportSessionSheet";
import { NewWorkspaceScreen, type NewWorkspaceLaunchedEvent } from "./NewWorkspaceScreen";
import { Sidebar } from "./Sidebar";
import {
  ArchivedWorkspacesDialog,
  runSafeArchiveWorkspaceFlow,
} from "./WorkspaceArchiveFlow";
import {
  openWorkspaceSidePaneTab,
  toggleWorkspaceSidePane,
  WorkspaceScreen,
} from "./WorkspaceScreen";

export interface AppShellProps {
  /** Render the Settings view (full-window 2-column Paseo Settings screen). */
  renderSettings: () => JSX.Element;
  /** Render the UI Gallery debug view. */
  renderGallery: () => JSX.Element;
  /** Opens a route inside a new desktop "land-on" window (called when `isMultiWindowSupported()`). */
  onOpenWindowRoute: (
    route: AppRoute,
    placement?: { origin?: Point; defaultPosition?: "center" },
  ) => void;
  /** Optional window route for secondary land-on windows. */
  windowRoute?: AppRoute;
}

const sidebarWidthSignal = signal(300);
const importSessionOpenSignal = signal(false);
const newWorkspaceProjectIdSignal = signal<string | null>(null);

/** Opens the dedicated Import Session sheet (`DIV-005`). */
export function openImportSessionSheet(): void {
  importSessionOpenSignal.set(true);
}
const newWorkspaceHostIdSignal = signal<string | null>(null);
const launchedAgentHintSignal = signal<{
  workspaceKey: string;
  agentId: string | null;
  provider?: string;
  model?: string;
  thinking?: string;
  tabKind?: "agent" | "terminal";
} | null>(null);
const lastNonSettingsRouteSignal = signal<AppRoute>({ kind: "home" });

export function lastNonSettingsRoute(): AppRoute {
  return lastNonSettingsRouteSignal();
}

export function registerShellCommands(deps: {
  dockRef: () => DockAreaRef | null;
  openWindowRoute: (route: AppRoute) => void;
}): () => void {
  const stops: Array<() => void> = [];

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.commandCenterOpen,
      label: () => t("shell.menu.commandCenter"),
      group: () => t("shell.commandCenter.groupNavigation"),
      shortcut: "mod+k",
      when: "!terminal && !browser_guest",
      run: () => setCommandCenterOpen(true),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.composerFocus,
      label: () => "Focus Composer",
      group: () => t("shell.commandCenter.groupNavigation"),
      shortcut: "mod+l",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        focusActiveComposer();
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarToggle,
      label: () => t("shell.menu.toggleSidebar"),
      group: () => t("shell.commandCenter.groupLayout"),
      shortcut: "mod+b",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => toggleSidebar(),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarToggleHostBadges,
      label: () => t("shell.menu.toggleHostBadges"),
      group: () => t("shell.commandCenter.groupLayout"),
      checked: () => showHostBadges(),
      run: () => setShowHostBadges(!showHostBadges()),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarSortLastPrompt,
      label: () => t("shell.menu.sortLastPrompt"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      run: () => setSidebarSortMode("lastPrompt"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarSortUpdated,
      label: () => t("shell.menu.sortUpdated"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      run: () => setSidebarSortMode("updatedAt"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workspaceScriptsToggle,
      label: () => t("scripts.title"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => openWorkspaceSidePaneTab("scripts"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.explorerToggle,
      label: () => t("explorer.title"),
      group: () => t("shell.commandCenter.groupLayout"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => openWorkspaceSidePaneTab("files"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.explorerPopOutSidePane,
      label: () => t("explorer.popOutSidePane"),
      group: () => t("shell.commandCenter.groupLayout"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = getActiveDockRef();
        if (ref) {
          ref.splitAt(1, "explorer:files", "right");
        } else {
          openWorkspaceSidePaneTab("files");
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workflowsOpen,
      label: () => t("workflows.panel.openPanel"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => openWorkspaceSidePaneTab("workflows"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.dockSplitSide,
      label: () => t("shell.menu.splitSidePane"),
      group: () => t("shell.commandCenter.groupLayout"),
      shortcut: "mod+\\",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        if (activeDockSplitCallback) {
          activeDockSplitCallback();
        } else {
          toggleWorkspaceSidePane();
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.terminalNewTab,
      label: () => t("terminal.openTab"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const r = currentRoute();
        if (r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal") {
          launchedAgentHintSignal.set({
            workspaceKey: `${r.hostId}:${r.workspaceId ?? ""}`,
            agentId: null,
            tabKind: "terminal",
          });
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.terminalNewSidePane,
      label: () => t("terminal.openSidePane"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        if (activeDockSplitTerminalCallback) {
          activeDockSplitTerminalCallback();
        } else {
          toggleWorkspaceSidePane();
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.dockToggleZoom,
      label: () => t("shell.menu.toggleZoom"),
      group: () => t("shell.commandCenter.groupLayout"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = getActiveDockRef();
        if (ref) {
          ref.toggleZoom();
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workspaceNew,
      label: () => t("shell.menu.newWorkspace"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      shortcut: "mod+n",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        newWorkspaceProjectIdSignal.set(null);
        setSelectedWorkspaceKey(null);
        navigate({ kind: "home" });
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workspaceOpenFolder,
      label: () => t("shell.menu.openFolder"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: async () => {
        if (!isMultiWindowSupported()) return;
        try {
          const picked = await FileDialog.openFolder({
            title: t("shell.menu.openFolder"),
          });
          if (picked) {
            shellAddProjectInitialPath.set(picked);
            shellAddProjectOpen.set(true);
          }
        } catch {
          shellAddProjectOpen.set(true);
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.windowNew,
      label: () => t("shell.menu.newWindow"),
      group: () => t("shell.commandCenter.groupNavigation"),
      shortcut: "mod+shift+n",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => deps.openWindowRoute({ kind: "home" }),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navHome,
      label: () => t("shell.dock.homeTab"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => {
        setSelectedWorkspaceKey(null);
        navigate({ kind: "home" });
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navSettings,
      label: () => t("shell.menu.settings"),
      group: () => t("shell.commandCenter.groupNavigation"),
      shortcut: "mod+,",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const cur = currentRoute();
        if (cur.kind !== "settings") {
          lastNonSettingsRouteSignal.set(cur);
        }
        navigate({ kind: "settings", section: "general" });
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navSchedules,
      label: () => t("schedules.navLabel"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => navigate({ kind: "schedules" }),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navGallery,
      label: () => t("shell.menu.gallery"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => navigate({ kind: "gallery" }),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.themeToggle,
      label: () => t("gallery.controls.appearance"),
      group: () => t("shell.commandCenter.groupAppearance"),
      run: () => setThemePreset(colorScheme() === "dark" ? "light" : "dark"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.localeToggle,
      label: () => t("gallery.controls.language"),
      group: () => t("shell.commandCenter.groupAppearance"),
      run: () =>
        setLocale(locale().toLowerCase().startsWith("zh") ? "en" : "zh-CN"),
    }),
  );

  stops.push(
    commandBus.registerAsyncProvider("workspaces", async (q) => {
      const needle = q.trim().toLowerCase();
      return workspacesMirror()
        .filter((ws) => {
          if (!needle) return true;
          const hay =
            `${ws.title ?? ""} ${ws.displayName} ${ws.hostLabel}`.toLowerCase();
          return hay.includes(needle);
        })
        .slice(0, 12)
        .map((ws) => ({
          id: `open-ws:${ws.hostId}:${ws.workspaceId}`,
          label: t("shell.commandCenter.openWorkspace", {
            name: ws.title ?? ws.displayName,
          }),
          group: t("shell.commandCenter.groupWorkspace"),
          disabled: false,
          runDynamic: () => {
            setSelectedWorkspaceKey(`${ws.hostId}:${ws.workspaceId}`);
            navigate({
              kind: "workspace",
              hostId: ws.hostId,
              workspaceId: ws.workspaceId,
            });
          },
        }));
    }),
  );

  stops.push(commandBus.bindKeymap());

  commandBus.setBlockedListener((_rec, when) => {
    setShellStatusBanner(
      t("shell.actions.commandBlocked", { context: when ?? "guarded" }),
    );
  });

  return () => {
    for (const stop of stops) stop();
    commandBus.setBlockedListener(undefined);
  };
}

export function openDesktopRouteWindow(
  route: AppRoute,
  renderContent: (targetRoute: AppRoute) => JSX.Element,
  placement?: { origin?: Point; defaultPosition?: "center" },
): boolean {
  if (!isMultiWindowSupported()) return false;
  const winId = windowIdForRoute(route);
  const title = formatRouteTitle(route);
  Window.open(() => renderContent(route), {
    id: winId,
    title,
    titleBar: { style: "hidden" },
    defaultSize: { width: 1200, height: 800 },
    defaultPosition: placement?.origin ?? placement?.defaultPosition ?? "center",
    restoreBounds: true,
  });
  setShellStatusBanner(
    t("shell.actions.windowOpened", { route: formatRoutePath(route) }),
  );
  return true;
}

/**
 * Paseo-aligned Desktop & Desktop-Web application shell:
 * - Full-window 2-column Settings screen when `route.kind === "settings"`
 * - Otherwise full-height `ResizablePanelGroup`:
 *   - Left: collapsible full-height `Sidebar` (`bg-sidebar`, starts at y=0)
 *   - Right: `NewWorkspaceScreen` | `WorkspaceScreen` (with collapsible Right Side Pane) | `SchedulesPage` | `PluginScreenHost`
 */
export function AppShell(props: AppShellProps): JSX.Element {
  void hydrateUsagePrefs();

  const disposeVoiceCallbacks = voiceSessionStore.setCallbacks({
    onOpenSpeechSettings: () => {
      void voiceSessionStore.closePanel("panel_closed");
      navigate({ kind: "settings", section: "speech" });
    },
    onOpenTimeline: ({ hostId, agentId }) => {
      if (!hostId || !agentId) return;
      navigate({ kind: "agent", hostId, agentId });
    },
  });
  cleanup(disposeVoiceCallbacks);

  const activeRoute = () => props.windowRoute ?? currentRoute();
  const addProjectOpen = shellAddProjectOpen;
  const newWorkspaceOpen = shellNewWorkspaceOpen;
  const archivedOpen = shellArchivedOpen;
  const lastUndoArchive = signal<{
    hostId: string;
    workspaceId: string;
    name: string;
  } | null>(null);

  const resolveTargetHost = (preferredHostId?: string | null) => {
    const hosts = hostsMirror();
    if (preferredHostId) {
      const exact = hosts.find((h) => h.hostId === preferredHostId);
      if (exact) return exact;
    }
    return hosts.find((h) => h.state === "connected") ?? hosts[0] ?? null;
  };

  const resolveActiveHostApi = (preferredHostId?: string | null): HostApi | null => {
    const target = resolveTargetHost(preferredHostId);
    if (!target) return null;
    try {
      return HostRuntime.getApi(target.hostId);
    } catch {
      return null;
    }
  };

  const activeProjectsForHost = (preferredHostId?: string | null) => {
    const target = resolveTargetHost(preferredHostId);
    if (!target) return [];
    return projectsMirror().filter((p) => p.hostId === target.hostId);
  };

  const openWorkspace = (ws: DirectoryWorkspaceView) => {
    setSelectedWorkspaceKey(`${ws.hostId}:${ws.workspaceId}`);
    launchedAgentHintSignal.set(null);
    navigate({
      kind: "workspace",
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
    });
  };

  // Keep sidebar active workspace selection synchronized with route changes (deep links, history, cold start).
  effect(() => {
    const r = currentRoute();
    if (
      (r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal") &&
      r.hostId &&
      r.workspaceId
    ) {
      const nextKey = `${r.hostId}:${r.workspaceId}`;
      queueMicrotask(() => {
        setSelectedWorkspaceKey(nextKey);
      });
    }
  });

  // Consume validated `open-project` actions from CLI wake-up / `secondInstance` / `openFiles` (SPC-05).
  effect(() => {
    const pending = pendingExternalAction();
    if (!pending || pending.kind !== "open-project") return;
    queueMicrotask(() => {
      const consumed = consumePendingExternalAction();
      if (!consumed || consumed.kind !== "open-project") return;
      const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
      const targetNorm = norm(consumed.dirPath);
      const existingWs = workspacesMirror().find(
        (w) => norm(w.cwd) === targetNorm,
      );
      if (existingWs) {
        setSelectedWorkspaceKey(`${existingWs.hostId}:${existingWs.workspaceId}`);
        navigate({
          kind: "workspace",
          hostId: existingWs.hostId,
          workspaceId: existingWs.workspaceId,
        });
        return;
      }
      shellAddProjectInitialPath.set(consumed.dirPath);
      addProjectOpen.set(true);
    });
  });

  const handleNewWorkspaceFromSidebar = (projectId?: string | null) => {
    newWorkspaceProjectIdSignal.set(projectId ?? null);
    setSelectedWorkspaceKey(null);
    navigate({ kind: "home" });
  };

  const handleNewWorkspaceLaunched = (event: NewWorkspaceLaunchedEvent) => {
    const ws = event.workspace;
    const key = `${ws.hostId}:${ws.workspaceId}`;
    setSelectedWorkspaceKey(key);
    launchedAgentHintSignal.set({
      workspaceKey: key,
      agentId: event.agentId ?? null,
      provider: event.provider,
      model: event.model,
      thinking: event.thinking,
      tabKind: event.mode === "terminal" ? "terminal" : "agent",
    });
    navigate({
      kind: "workspace",
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
    });
  };

  const handleArchiveWorkspace = async (ws: DirectoryWorkspaceView) => {
    const res = await runSafeArchiveWorkspaceFlow({
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
      workspaceName: ws.title ?? ws.displayName,
      onNotice: (notice) => {
        if (notice.undoWorkspace) {
          lastUndoArchive.set(notice.undoWorkspace);
        }
        setShellStatusBanner(notice.message);
      },
    });
    if (res.archived) {
      if (selectedWorkspaceKey() === `${ws.hostId}:${ws.workspaceId}`) {
        setSelectedWorkspaceKey(null);
        navigate({ kind: "home" });
      }
      void refreshDirectoryMirror();
    }
  };

  const handleUndoLastArchive = async () => {
    const pending = lastUndoArchive();
    if (!pending) return;
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(pending.hostId);
      await api.unarchiveWorkspace(pending.workspaceId);
      lastUndoArchive.set(null);
      setShellStatusBanner(
        t("shell.archive.undoSuccess", { name: pending.name }),
      );
      void refreshDirectoryMirror();
    } catch (err) {
      setShellStatusBanner(String(err));
    } finally {
      api?.dispose();
    }
  };

  const resolveActiveWorkspace = (
    route: AppRoute,
  ): DirectoryWorkspaceView | null => {
    if (route.kind === "workspace") {
      return findWorkspaceByIds(route.hostId, route.workspaceId) ?? null;
    }
    if (route.kind === "agent" || route.kind === "terminal") {
      if (route.workspaceId) {
        return findWorkspaceByIds(route.hostId, route.workspaceId) ?? null;
      }
      return workspacesMirror().find((w) => w.hostId === route.hostId) ?? null;
    }
    return null;
  };

  return (
    <View testID="app-shell-root" class="flex-1 bg-background text-foreground">
      {() => {
        const route = activeRoute();

        // Full-window Paseo 2-column Settings screen (replaces workspace sidebar).
        if (route.kind === "settings") {
          return props.renderSettings();
        }

        // Debug UI Gallery (hidden from chrome; accessible via Help menu or Command Center).
        if (route.kind === "gallery") {
          return (
            <View class="min-h-0 flex-1 bg-background">
              <WindowDragBar
                safeLeft
                safeRight
                class="justify-between border-b border-border bg-sidebar px-3"
              >
                <Button
                  testID="gallery-back-btn"
                  variant="ghost"
                  size="sm"
                  onPress={() => navigate(lastNonSettingsRoute())}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="arrow-left" size="sm" tone="foreground" />
                    <Text class="text-xs font-medium text-foreground">
                      {t("shell.titleBar.backToWorkspace")}
                    </Text>
                  </View>
                </Button>
                <Text class="text-xs font-semibold text-muted-foreground">
                  {t("shell.titleBar.gallery")}
                </Text>
                <View />
              </WindowDragBar>
              <View class="min-h-0 flex-1">{props.renderGallery()}</View>
            </View>
          );
        }

        return (
          <ResizablePanelGroup
            testID="app-shell-split"
            axis="horizontal"
            class="min-h-0 flex-1 bg-background"
          >
            {/* Full-height Paseo Left Sidebar (starts at y=0, collapsible via PanelLeft / Ctrl+B) */}
            <ResizablePanel
              testID="app-shell-sidebar-panel"
              size={sidebarWidthSignal()}
              minSize={220}
              maxSize={420}
              fixed
              visible={sidebarOpen()}
              onResize={({ size }) => sidebarWidthSignal.set(size)}
              class="min-h-0 bg-sidebar"
            >
              <Sidebar
                safeLeft
                onOpenWorkspace={openWorkspace}
                onOpenWorkspaceInNewWindow={(ws) =>
                  props.onOpenWindowRoute({
                    kind: "workspace",
                    hostId: ws.hostId,
                    workspaceId: ws.workspaceId,
                  })
                }
                onCopyWorkspaceLink={(ws) => {
                  const link = formatDeepLink({
                    kind: "workspace",
                    hostId: ws.hostId,
                    workspaceId: ws.workspaceId,
                  });
                  setShellStatusBanner(
                    `${t("shell.actions.deepLinkCopied")}: ${link}`,
                  );
                }}
                onArchiveWorkspace={(ws) => void handleArchiveWorkspace(ws)}
                onNewWorkspace={handleNewWorkspaceFromSidebar}
                onAddProject={() => {
                  shellAddProjectInitialPath.set(undefined);
                  addProjectOpen.set(true);
                }}
                onOpenArchived={() => archivedOpen.set(true)}
                onToggleSidebar={() => setSidebarOpen(false)}
              />
            </ResizablePanel>

            {/* Right Primary Canvas */}
            <ResizablePanel
              testID="app-shell-main-panel"
              minSize={420}
              class="min-h-0 flex-1 bg-background"
            >
              <View class="min-h-0 flex-1 bg-background">
                {/* Transient feedback banner (hidden when idle) */}
                {() => {
                  const notice = lastPopOutNotice() ?? shellStatusBanner();
                  if (!notice) return null;
                  return (
                    <View
                      testID="shell-status-banner"
                      class="flex-row items-center justify-between gap-2 border-b border-border bg-surface-1 px-3 py-1"
                    >
                      <Text class="text-xs text-muted-foreground">{notice}</Text>
                      <View class="flex-row items-center gap-1">
                        {() =>
                          lastUndoArchive() ? (
                            <Button
                              testID="shell-banner-undo-archive-btn"
                              variant="outline"
                              size="sm"
                              onPress={() => void handleUndoLastArchive()}
                            >
                              {t("shell.archive.undoAction")}
                            </Button>
                          ) : null
                        }
                        <IconButton
                          icon="x"
                          size="sm"
                          variant="ghost"
                          accessibilityLabel={t("ui.dismiss")}
                          onPress={() => {
                            lastUndoArchive.set(null);
                            setLastPopOutNotice(null);
                            setShellStatusBanner(null);
                          }}
                        />
                      </View>
                    </View>
                  );
                }}

                {/* Main Content Route Switcher */}
                <View class="min-h-0 flex-1">
                  {() => {
                    const r = activeRoute();
                    if (r.kind === "schedules") {
                      return (
                        <SchedulesPage
                          sidebarOpen={sidebarOpen()}
                          onToggleSidebar={() => toggleSidebar()}
                          onBack={() => navigate({ kind: "home" })}
                          onOpenHostSettings={() =>
                            navigate({ kind: "settings", section: "hosts" })
                          }
                        />
                      );
                    }
                    if (r.kind === "plugin") {
                      return (
                        <PluginScreenHost
                          pluginId={r.pluginId}
                          screenId={r.screenId}
                          rawQuery={r.query}
                        />
                      );
                    }

                    const activeWs = resolveActiveWorkspace(r);
                    if (activeWs) {
                      const hint = launchedAgentHintSignal();
                      const key = `${activeWs.hostId}:${activeWs.workspaceId}`;
                      const matchedHint =
                        hint && hint.workspaceKey === key ? hint : null;
                      const explicitAgentId =
                        r.kind === "agent"
                          ? r.agentId
                          : matchedHint?.agentId ?? null;
                      return (
                        <WorkspaceScreen
                          workspace={activeWs}
                          sidebarOpen={sidebarOpen()}
                          initialAgentId={explicitAgentId}
                          initialProvider={matchedHint?.provider}
                          initialModel={matchedHint?.model}
                          initialThinking={matchedHint?.thinking}
                          initialTabKind={
                            r.kind === "terminal"
                              ? "terminal"
                              : matchedHint?.tabKind
                          }
                          initialTerminalId={
                            r.kind === "terminal" ? r.terminalId : undefined
                          }
                          onDockRefChange={(ref, actions) => {
                            activeDockRef = ref;
                            activeDockSplitCallback = actions?.splitActiveSide ?? null;
                            activeDockSplitTerminalCallback =
                              actions?.splitTerminalSide ?? null;
                          }}
                          onToggleSidebar={() => toggleSidebar()}
                          onNewWorkspace={() =>
                            handleNewWorkspaceFromSidebar(activeWs.projectId)
                          }
                          onOpenInNewWindow={props.onOpenWindowRoute}
                          onArchiveWorkspace={(ws) =>
                            void handleArchiveWorkspace(ws)
                          }
                        />
                      );
                    }

                    return (
                      <NewWorkspaceScreen
                        sidebarOpen={sidebarOpen()}
                        initialProjectId={newWorkspaceProjectIdSignal()}
                        onToggleSidebar={() => toggleSidebar()}
                        onAddProject={() => {
                          shellAddProjectInitialPath.set(undefined);
                          addProjectOpen.set(true);
                        }}
                        onOpenWorktreeDialog={(projectId, hostId) => {
                          newWorkspaceProjectIdSignal.set(projectId);
                          newWorkspaceHostIdSignal.set(hostId ?? null);
                          newWorkspaceOpen.set(true);
                        }}
                        onLaunched={handleNewWorkspaceLaunched}
                      />
                    );
                  }}
                </View>
              </View>
            </ResizablePanel>
          </ResizablePanelGroup>
        );
      }}

      <CommandCenter />
      <UsageModal />
      <DesktopRealtimeVoiceHost />

      <AddProjectDialog
        open={addProjectOpen()}
        initialPath={shellAddProjectInitialPath()}
        hosts={hostsMirror().map((h) => ({
          hostId: h.hostId,
          label: h.label,
          connected: h.state === "connected",
        }))}
        initialHostId={
          hostsMirror().find((h) => h.state === "connected")?.hostId ??
          hostsMirror()[0]?.hostId ??
          null
        }
        getApi={resolveActiveHostApi}
        getApiForHost={(hid) => resolveActiveHostApi(hid)}
        disposeApi
        onOpenChange={(open) => {
          addProjectOpen.set(open);
          if (!open) shellAddProjectInitialPath.set(undefined);
        }}
        onProjectAdded={({ projectId, displayName, cwd }) => {
          addProjectOpen.set(false);
          if (projectId) {
            newWorkspaceProjectIdSignal.set(projectId);
          }
          setShellStatusBanner(
            t("composerDeep.addProjectSuccess", { name: displayName ?? cwd }),
          );
          void refreshDirectoryMirror();
        }}
      />

      <ImportSessionSheet
        open={importSessionOpenSignal()}
        getApi={resolveActiveHostApi}
        disposeApi
        onOpenChange={(open) => importSessionOpenSignal.set(open)}
        onImported={({ workspaceId, provider, sessionId }) => {
          importSessionOpenSignal.set(false);
          setShellStatusBanner(`Imported ${provider} session (${sessionId})`);
          void refreshDirectoryMirror();
          const host = resolveTargetHost(null);
          if (host && workspaceId) {
            setSelectedWorkspaceKey(`${host.hostId}:${workspaceId}`);
            navigate({
              kind: "workspace",
              hostId: host.hostId,
              workspaceId,
            });
          }
        }}
      />

      <NewWorkspaceDialog
        open={newWorkspaceOpen()}
        initialProjectId={newWorkspaceProjectIdSignal()}
        projects={activeProjectsForHost(newWorkspaceHostIdSignal())}
        getApi={() => resolveActiveHostApi(newWorkspaceHostIdSignal())}
        disposeApi
        onOpenChange={(open) => newWorkspaceOpen.set(open)}
        onRequestAddProject={() => {
          shellAddProjectInitialPath.set(undefined);
          addProjectOpen.set(true);
        }}
        onWorkspaceCreated={({ workspaceId, title, cwd }) => {
          const targetHost = resolveTargetHost(newWorkspaceHostIdSignal());
          newWorkspaceOpen.set(false);
          setShellStatusBanner(
            t("composerDeep.newWorkspaceProgressCreated", {
              name: title ?? cwd,
            }),
          );
          if (targetHost && workspaceId) {
            setSelectedWorkspaceKey(`${targetHost.hostId}:${workspaceId}`);
            launchedAgentHintSignal.set(null);
            navigate({
              kind: "workspace",
              hostId: targetHost.hostId,
              workspaceId,
            });
          }
          void refreshDirectoryMirror();
        }}
      />

      <ArchivedWorkspacesDialog
        open={archivedOpen()}
        hostId={
          hostsMirror().find((h) => h.state === "connected")?.hostId ??
          hostsMirror()[0]?.hostId ??
          null
        }
        onOpenChange={(open) => archivedOpen.set(open)}
        onRestored={(_id, name) => {
          lastUndoArchive.set(null);
          setShellStatusBanner(t("shell.archive.restoreSuccess", { name }));
          void refreshDirectoryMirror();
        }}
      />
    </View>
  );
}

let activeDockRef: DockAreaRef | null = null;
let activeDockSplitCallback: (() => void) | null = null;
let activeDockSplitTerminalCallback: (() => void) | null = null;
const shellAddProjectOpen = signal(false);
const shellAddProjectInitialPath = signal<string | undefined>(undefined);
const shellNewWorkspaceOpen = signal(false);
const shellArchivedOpen = signal(false);

export function getActiveDockRef(): DockAreaRef | null {
  return activeDockRef;
}
