import {
  cleanup,
  computed,
  effect,
  lifecycle,
  platform,
  signal,
  Text,
  untracked,
  View,
  type JSX,
  type Point,
} from "nsh";
import { currentWindow, focusedWindow, isAvailable as desktopAvailable } from "nsh/desktop";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import type { ShellShortcutActions } from "../actions/shell_shortcuts";
import { SchedulesPage } from "../automation/schedules";
import { AddProjectDialog } from "../projects/AddProjectDialog";
import { NewWorkspaceDialog } from "../workspace/NewWorkspaceDialog";
import { PluginScreenHost, PluginsGalleryScreen } from "../plugins";
import {
  consumePendingExternalAction,
  currentRoute,
  formatDeepLink,
  navigate,
  pendingExternalAction,
  type AppRoute,
} from "../router";
import {
  lastPopOutNotice,
  focusMode,
  setFocusMode,
  manualWorkspaceOrder,
  sidebarSortMode,
  sortSidebarWorkspaces,
  setLastPopOutNotice,
  setShellStatusBanner,
  setSidebarOpen,
  shellStatusBanner,
  sidebarOpen,
  sidebarWidth,
  setSidebarWidth,
  toggleSidebar,
} from "../store";
import {
  Button,
  createToastQueue,
  deriveIdentityColorId,
  Icon,
  IconButton,
  ResizablePanel,
  ResizablePanelGroup,
  Toast,
  ToastStack,
  WindowDragBar,
  type DockAreaRef,
} from "../ui";
import { hydrateUsagePrefs, UsageModal } from "../usage";
import { DesktopRealtimeVoiceHost, voiceSessionStore } from "../voice";
import { createWorkspaceArchiveUndoController } from "../workspace/workspace_archive_undo";
import { CommandCenter } from "./CommandCenter";
import { KeyboardShortcutsDialog } from "./KeyboardShortcutsDialog";
import { createWorkspaceSwitcher, WorkspaceSwitcherHud } from "./WorkspaceSwitcherHud";
import { recordWorkspaceVisit, workspaceKey } from "../store/workspace_mru_store";
import {
  clearWorkspaceAttention,
  workspaceAttentionSignal,
} from "../store/workspace_attention_store";
import {
  findWorkspaceByIds,
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  selectedWorkspaceKey,
  setSelectedWorkspaceKey,
  workspacesMirror,
  type DirectoryProjectView,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import {
  importSessionOpen,
  lastNonSettingsRoute,
  launchedAgentHint,
  newWorkspaceHostId,
  newWorkspaceProjectId,
  setImportSessionOpen,
  setLaunchedAgentHint,
  setNewWorkspaceHostId,
  setNewWorkspaceProjectId,
} from "../store/shell_navigation_store";
import type { WorkspaceShortcutActions } from "../store/workspace_tabs_store";
import { ImportSessionSheet } from "./ImportSessionSheet";
import { NewWorkspaceScreen, type NewWorkspaceLaunchedEvent } from "./NewWorkspaceScreen";
import { ProjectEditSheet } from "./ProjectEditSheet";
import { Sidebar } from "./Sidebar";
import { WelcomeScreen } from "./WelcomeScreen";
import { WorkspaceScreen } from "./WorkspaceScreen";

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

interface WorkspaceRouteSlotProps {
  readonly targetWsKey: string;
  readonly getSidebarOpen: () => boolean;
  readonly getFocusMode: () => boolean;
  readonly getActiveRoute: () => AppRoute;
  readonly resolveActiveWorkspace: (route: AppRoute) => DirectoryWorkspaceView | null;
  readonly getMatchedHint: () => {
    workspaceKey: string;
    agentId: string | null;
    provider?: string;
    model?: string;
    thinking?: string;
    tabKind?: "agent" | "terminal";
  } | null;
  readonly allocateMountToken: () => number;
  readonly onDockRefChange: (
    mountToken: number,
    ref: DockAreaRef | null,
    actions?: WorkspaceShortcutActions | null,
  ) => void;
  readonly onToggleSidebar: () => void;
  readonly onNewWorkspace: (projectId: string | null) => void;
  readonly onOpenInNewWindow: AppShellProps["onOpenWindowRoute"];
  readonly onArchiveWorkspace: (ws: DirectoryWorkspaceView) => void;
}

function WorkspaceRouteSlot(props: WorkspaceRouteSlotProps): JSX.Element {
  const mountToken = props.allocateMountToken();
  let cachedWs = untracked(() => {
    const initial = props.resolveActiveWorkspace(props.getActiveRoute());
    return initial && `${initial.hostId}:${initial.workspaceId}` === props.targetWsKey
      ? initial
      : workspacesMirror().find(
          (w) => `${w.hostId}:${w.workspaceId}` === props.targetWsKey,
        ) ?? null;
  });
  const currentWs = (): DirectoryWorkspaceView => {
    const routeWs = props.resolveActiveWorkspace(props.getActiveRoute());
    if (routeWs && `${routeWs.hostId}:${routeWs.workspaceId}` === props.targetWsKey) {
      cachedWs = routeWs;
      return routeWs;
    }
    const fallback = workspacesMirror().find(
      (w) => `${w.hostId}:${w.workspaceId}` === props.targetWsKey,
    );
    if (fallback) {
      cachedWs = fallback;
      return fallback;
    }
    return cachedWs!;
  };
  const matchedHint = () => {
    const hint = props.getMatchedHint();
    return hint && hint.workspaceKey === props.targetWsKey ? hint : null;
  };
  return (
    <WorkspaceScreen
      workspace={currentWs()}
      sidebarOpen={props.getSidebarOpen()}
      focusMode={props.getFocusMode()}
      initialAgentId={(() => {
        const r = props.getActiveRoute();
        return r.kind === "agent"
          ? r.agentId
          : matchedHint()?.agentId ?? null;
      })()}
      initialProvider={matchedHint()?.provider}
      initialModel={matchedHint()?.model}
      initialThinking={matchedHint()?.thinking}
      initialTabKind={(() => {
        const r = props.getActiveRoute();
        return r.kind === "terminal"
          ? "terminal"
          : matchedHint()?.tabKind;
      })()}
      initialTerminalId={(() => {
        const r = props.getActiveRoute();
        return r.kind === "terminal" ? r.terminalId : undefined;
      })()}
      onDockRefChange={(ref, actions) =>
        props.onDockRefChange(mountToken, ref, actions)
      }
      onToggleSidebar={props.onToggleSidebar}
      onNewWorkspace={() => props.onNewWorkspace(currentWs().projectId ?? null)}
      onOpenInNewWindow={props.onOpenInNewWindow}
      onArchiveWorkspace={props.onArchiveWorkspace}
    />
  );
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

  const window = currentWindow();
  const localRoute = signal<AppRoute | undefined>(undefined);
  const workspaceActions = signal<WorkspaceShortcutActions | null>(null);
  const activeRoute = () => localRoute() ?? props.windowRoute ?? currentRoute();
  const addProjectOpen = shellAddProjectOpen;
  const newWorkspaceOpen = shellNewWorkspaceOpen;
  const forceNewWorkspaceOnEmptyHosts = signal(false);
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
  const archiveUndo = createWorkspaceArchiveUndoController({
    isViewingWorkspace: (hostId, workspaceId) => {
      const targetKey = `${hostId}:${workspaceId}`;
      const activeWs = resolveActiveWorkspace(activeRoute());
      return Boolean(
        (activeWs && `${activeWs.hostId}:${activeWs.workspaceId}` === targetKey) ||
        selectedWorkspaceKey() === targetKey,
      );
    },
    leaveWorkspace: () => {
      setSelectedWorkspaceKey(null);
      if (props.windowRoute) {
        localRoute.set({ kind: "home" });
      } else {
        navigate({ kind: "home" });
      }
    },
  });
  const toastQueue = createToastQueue({ limit: 4, defaultTimeout: 4500 });
  effect(() => {
    const notice = lastPopOutNotice() ?? shellStatusBanner();
    if (!notice) return;
    const hasUndo = Boolean(archiveUndo.lastUndoArchive());
    let cancelled = false;
    cleanup(() => {
      cancelled = true;
    });
    queueMicrotask(() => {
      if (cancelled) return;
      toastQueue.show({
        id: hasUndo ? "shell-archive-undo" : "shell-notice",
        variant: "info",
        title: notice,
        timeout: hasUndo ? 8000 : 4500,
        actionLabel: hasUndo ? t("shell.archive.undoAction") : undefined,
        onAction: hasUndo
          ? () => {
              void commandBus.execute(COMMAND_IDS.workspaceArchiveUndo, "button");
            }
          : undefined,
      });
      if (!hasUndo) {
        setLastPopOutNotice(null);
        setShellStatusBanner(null);
      }
    });
  });
  const projectEdit = signal<DirectoryProjectView | null>(null);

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
    const route = { kind: "workspace", hostId: ws.hostId, workspaceId: ws.workspaceId } as const;
    const att = workspaceAttentionSignal(ws.hostId, ws.workspaceId)();
    if (ws.unread || ws.attentionReason || att.unread || att.attentionReason) {
      void clearWorkspaceAttention(ws.hostId, ws.workspaceId).catch(() => {});
    }
    if (props.windowRoute) {
      localRoute.set(route);
    } else {
      setSelectedWorkspaceKey(workspaceKey(ws));
      setLaunchedAgentHint(null);
      navigate(route);
    }
  };

  // Keep sidebar active workspace selection synchronized with route changes (deep links, history, cold start).
  effect(() => {
    const r = currentRoute();
    const isWindowActive = lifecycle() === "active";
    if (
      (r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal") &&
      r.hostId &&
      r.workspaceId
    ) {
      const nextKey = workspaceKey({ hostId: r.hostId, workspaceId: r.workspaceId });
      const activeWs = isWindowActive ? findWorkspaceByIds(r.hostId, r.workspaceId) : undefined;
      queueMicrotask(() => {
        recordWorkspaceVisit(nextKey);
        setSelectedWorkspaceKey(nextKey);
        if (activeWs && (activeWs.unread || activeWs.attentionReason)) {
          void clearWorkspaceAttention(activeWs.hostId, activeWs.workspaceId).catch(() => {});
        }
      });
    }
  });

  // Consume validated `open-project` actions from CLI wake-up / `secondInstance` / `openFiles`.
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
    forceNewWorkspaceOnEmptyHosts.set(true);
    setNewWorkspaceProjectId(projectId ?? null);
    setSelectedWorkspaceKey(null);
    navigate({ kind: "home" });
  };

  const handleNewWorkspaceLaunched = (event: NewWorkspaceLaunchedEvent) => {
    const ws = event.workspace;
    const key = `${ws.hostId}:${ws.workspaceId}`;
    setSelectedWorkspaceKey(key);
    setLaunchedAgentHint({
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

  const switcher = createWorkspaceSwitcher(() => {
    const workspace = resolveActiveWorkspace(activeRoute());
    return workspace ? workspaceKey(workspace) : null;
  }, openWorkspace);
  const workspaceOrder = computed(() => {
    const rows = sortSidebarWorkspaces(workspacesMirror(), sidebarSortMode(), manualWorkspaceOrder());
    return rows.filter((row) => row.pinned).concat(rows.filter((row) => !row.pinned));
  });
  const shortcutTarget: ShellShortcutActions = {
    workspace: () => resolveActiveWorkspace(activeRoute()),
    tabs: workspaceActions,
    workspaceAt: (index, relative) => {
      const rows = workspaceOrder();
      if (!relative || !rows.length) return rows[index];
      const active = resolveActiveWorkspace(activeRoute());
      const current = active ? rows.findIndex((row) => workspaceKey(row) === workspaceKey(active)) : -1;
      return rows[current < 0 ? (index > 0 ? 0 : rows.length - 1) : (current + index + rows.length) % rows.length];
    },
    openWorkspace,
    archive: (ws) => archiveUndo.archiveWorkspace(ws),
    pin: async (workspace) => {
      let api: HostApi | undefined;
      try {
        api = HostRuntime.getApi(workspace.hostId);
        await api.setWorkspacePin(workspace.workspaceId, !workspace.pinned);
        await refreshDirectoryMirror();
      } catch (error) {
        setShellStatusBanner(String(error));
      } finally {
        api?.dispose();
      }
    },
    hasUndoArchive: () => archiveUndo.hasUndoArchive(),
    undoArchive: () => archiveUndo.undoLastArchive(),
    switcher: () => switcher,
  };
  const dock = { ref: null as DockAreaRef | null };
  let activeWorkspaceMountToken = 0;
  const shellFrameKind = computed(() => {
    const kind = activeRoute().kind;
    if (kind === "settings") return "settings" as const;
    if (kind === "gallery") return "gallery" as const;
    return "shell" as const;
  });
  const mainRouteSlotKey = computed(() => {
    const r = activeRoute();
    if (r.kind === "schedules") return "schedules";
    if (r.kind === "plugins") {
      const pid = r.pluginId ?? (r.owner && r.slug ? `${r.owner}/${r.slug}` : "");
      return `plugins:${r.tab ?? ""}:${pid}`;
    }
    if (r.kind === "plugin") return `plugin:${r.pluginId}:${r.screenId}:${r.query ?? ""}`;
    const activeWs = resolveActiveWorkspace(r);
    if (activeWs) return `ws:${activeWs.hostId}:${activeWs.workspaceId}`;
    if (hostsMirror().length === 0 && !forceNewWorkspaceOnEmptyHosts()) return "welcome";
    return "new-workspace";
  });
  effect(() => {
    if (!mainRouteSlotKey().startsWith("ws:")) {
      activeWorkspaceMountToken += 1;
      queueMicrotask(() => {
        if (!mainRouteSlotKey().startsWith("ws:")) {
          dock.ref = null;
          workspaceActions.set(null);
        }
      });
    }
  });
  shellShortcutTargets.update((targets) => new Map(targets).set(window.id, shortcutTarget));
  shellDocks.set(window.id, dock);
  cleanup(() => {
    shellShortcutTargets.update((targets) => {
      if (targets.get(window.id) !== shortcutTarget) return targets;
      const next = new Map(targets);
      next.delete(window.id);
      return next;
    });
    if (shellDocks.get(window.id) === dock) shellDocks.delete(window.id);
  });
  effect(() => {
    const focused = focusedWindow();
    if (focused && focused.id !== window.id) switcher.cancel();
  });

  return (
    <View testID="app-shell-root" class="flex-1 bg-background text-foreground" onKeyUp={switcher.release}>
      {() => {
        const frame = shellFrameKind();

        // Full-window Paseo 2-column Settings screen (replaces workspace sidebar).
        if (frame === "settings") {
          return props.renderSettings();
        }

        // Debug UI Gallery (hidden from chrome; accessible via Help menu or Command Center).
        if (frame === "gallery") {
          return (
            <View class="min-h-0 flex-1 bg-background">
              <WindowDragBar
                class="justify-between border-b border-border bg-sidebar"
              >
                <View desktop={desktopAvailable ? { windowDrag: false } : undefined}>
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
                </View>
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
              size={sidebarWidth()}
              minSize={200}
              maxSize={600}
              fixed
              visible={sidebarOpen() && !focusMode()}
              onResize={({ size }) => setSidebarWidth(size)}
              class="min-h-0 bg-sidebar"
            >
              <Sidebar
                activeWorkspace={() => resolveActiveWorkspace(activeRoute())}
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
                onArchiveWorkspace={(ws) => void archiveUndo.archiveWorkspace(ws)}
                onNewWorkspace={handleNewWorkspaceFromSidebar}
                onAddProject={() => {
                  shellAddProjectInitialPath.set(undefined);
                  addProjectOpen.set(true);
                }}
                onEditProject={(project) => projectEdit.set(project)}
                onOpenArchived={() => void commandBus.execute(COMMAND_IDS.commandCenterArchived, "button")}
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
                {() =>
                  focusMode() && !mainRouteSlotKey().startsWith("ws:") ? (
                    <WindowDragBar
                      testID="focus-mode-bar"
                      class="justify-end border-b border-border bg-sidebar"
                    >
                      <View desktop={desktopAvailable ? { windowDrag: false } : undefined}>
                        <Button
                          testID="focus-mode-exit-btn"
                          variant="ghost"
                          size="sm"
                          onPress={() => setFocusMode(false)}
                        >
                          <View class="flex-row items-center gap-1.5">
                            <Icon name="x" size="xs" tone="muted-foreground" />
                            <Text class="text-xs text-foreground">{t("shell.menu.exitFocusMode")}</Text>
                          </View>
                        </Button>
                      </View>
                    </WindowDragBar>
                  ) : null
                }

                {/* Main Content Route Switcher */}
                <View class="min-h-0 flex-1">
                  {() => {
                    const slotKey = mainRouteSlotKey();
                    if (slotKey === "schedules") {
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
                    if (slotKey.startsWith("plugins:")) {
                      const pluginsRoute = untracked(() => activeRoute());
                      const tab =
                        pluginsRoute.kind === "plugins" ? pluginsRoute.tab : undefined;
                      const pluginId =
                        pluginsRoute.kind === "plugins"
                          ? pluginsRoute.pluginId ??
                            (pluginsRoute.owner && pluginsRoute.slug
                              ? `${pluginsRoute.owner}/${pluginsRoute.slug}`
                              : null)
                          : null;
                      return (
                        <View class="min-h-0 flex-1 bg-background">
                          <WindowDragBar class="justify-between">
                            <View
                              desktop={desktopAvailable ? { windowDrag: false } : undefined}
                              class="flex-row items-center gap-1"
                            >
                              {() =>
                                !sidebarOpen() ? (
                                  <>
                                    <IconButton
                                      testID="collapsed-toggle-sidebar-btn"
                                      icon="panel-left"
                                      size="sm"
                                      variant="ghost"
                                      accessibilityLabel={t("shell.titleBar.toggleSidebar")}
                                      onPress={() => toggleSidebar()}
                                    />
                                    <IconButton
                                      testID="collapsed-search-btn"
                                      icon="search"
                                      size="sm"
                                      variant="ghost"
                                      accessibilityLabel={t("shell.titleBar.commandCenter")}
                                      onPress={() =>
                                        void commandBus.execute(
                                          COMMAND_IDS.commandCenterOpen,
                                          "button",
                                        )
                                      }
                                    />
                                  </>
                                ) : null
                              }
                            </View>
                            <View />
                          </WindowDragBar>
                          <PluginsGalleryScreen
                            initialTab={tab}
                            initialPluginId={pluginId}
                            onOpenSettings={() =>
                              navigate({ kind: "settings", section: "plugins" })
                            }
                            onBack={() => navigate({ kind: "home" })}
                          />
                        </View>
                      );
                    }
                    if (slotKey.startsWith("plugin:")) {
                      const pluginRoute = untracked(() => activeRoute());
                      if (pluginRoute.kind !== "plugin") return null;
                      return (
                        <PluginScreenHost
                          pluginId={pluginRoute.pluginId}
                          screenId={pluginRoute.screenId}
                          rawQuery={pluginRoute.query}
                        />
                      );
                    }

                    if (slotKey.startsWith("ws:")) {
                      return (
                        <WorkspaceRouteSlot
                          targetWsKey={slotKey.slice(3)}
                          getSidebarOpen={() => sidebarOpen()}
                          getFocusMode={() => focusMode()}
                          getActiveRoute={() => activeRoute()}
                          resolveActiveWorkspace={resolveActiveWorkspace}
                          getMatchedHint={() => launchedAgentHint()}
                          allocateMountToken={() => ++activeWorkspaceMountToken}
                          onDockRefChange={(mountToken, ref, actions) => {
                            if (ref === null && actions == null && mountToken !== activeWorkspaceMountToken) {
                              return;
                            }
                            dock.ref = ref;
                            workspaceActions.set(actions ?? null);
                          }}
                          onToggleSidebar={() => toggleSidebar()}
                          onNewWorkspace={(projectId) =>
                            handleNewWorkspaceFromSidebar(projectId)
                          }
                          onOpenInNewWindow={props.onOpenWindowRoute}
                          onArchiveWorkspace={(ws) =>
                            void archiveUndo.archiveWorkspace(ws)
                          }
                        />
                      );
                    }

                    if (slotKey === "welcome") {
                      return (
                        <WelcomeScreen
                          onOpenSettings={() => navigate({ kind: "settings", section: "hosts" })}
                          onToggleSidebar={sidebarOpen() ? undefined : () => toggleSidebar()}
                        />
                      );
                    }

                    return (
                      <NewWorkspaceScreen
                        sidebarOpen={sidebarOpen()}
                        initialProjectId={newWorkspaceProjectId()}
                        onToggleSidebar={() => toggleSidebar()}
                        onAddProject={() => {
                          shellAddProjectInitialPath.set(undefined);
                          addProjectOpen.set(true);
                        }}
                        onOpenWorktreeDialog={(projectId, hostId) => {
                          setNewWorkspaceProjectId(projectId);
                          setNewWorkspaceHostId(hostId ?? null);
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

      <CommandCenter
        onOpenWorkspace={openWorkspace}
        activeWorkspace={() => resolveActiveWorkspace(activeRoute())}
        onOpenFile={(path) => workspaceActions()?.openEditor(path)}
        modelChoices={() => workspaceActions()?.activeComposer()?.modelChoices() ?? []}
        onRestored={(hostId, workspaceId) => {
          archiveUndo.clearIfMatch(hostId, workspaceId);
        }}
      />
      <KeyboardShortcutsDialog />
      <WorkspaceSwitcherHud switcher={switcher} />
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
            setNewWorkspaceProjectId(projectId);
          }
          setShellStatusBanner(
            t("composerControls.addProjectSuccess", { name: displayName ?? cwd }),
          );
          void refreshDirectoryMirror();
        }}
      />

      {() => {
        const project = projectEdit();
        if (!project) return null;
        return (
          <ProjectEditSheet
            open
            projectId={project.projectId}
            initialName={project.customName ?? project.displayName}
            initialColor={deriveIdentityColorId(`${project.hostId}:${project.projectId}`)}
            getApi={() => resolveActiveHostApi(project.hostId)}
            onOpenChange={(open) => {
              if (!open) projectEdit.set(null);
            }}
            onSaved={() => {
              projectEdit.set(null);
              void refreshDirectoryMirror();
            }}
          />
        );
      }}

      <ImportSessionSheet
        open={importSessionOpen()}
        getApi={resolveActiveHostApi}
        disposeApi
        onOpenChange={(open) => setImportSessionOpen(open)}
        onImported={({ workspaceId, provider, sessionId }) => {
          setImportSessionOpen(false);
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
        initialProjectId={newWorkspaceProjectId()}
        projects={activeProjectsForHost(newWorkspaceHostId())}
        getApi={() => resolveActiveHostApi(newWorkspaceHostId())}
        disposeApi
        onOpenChange={(open) => newWorkspaceOpen.set(open)}
        onRequestAddProject={() => {
          shellAddProjectInitialPath.set(undefined);
          addProjectOpen.set(true);
        }}
        onWorkspaceCreated={({ workspaceId, title, cwd, options, metadata }) => {
          const targetHost = resolveTargetHost(newWorkspaceHostId());
          newWorkspaceOpen.set(false);
          const customBanner =
            typeof metadata?.statusBanner === "string" && metadata.statusBanner.trim()
              ? metadata.statusBanner.trim()
              : typeof options?.statusBanner === "string" && options.statusBanner.trim()
                ? options.statusBanner.trim()
                : null;
          setShellStatusBanner(
            customBanner ??
              t("composerControls.newWorkspaceProgressCreated", {
                name: title ?? cwd,
              }),
          );
          if (targetHost && workspaceId && options?.autoNavigate !== false) {
            setSelectedWorkspaceKey(`${targetHost.hostId}:${workspaceId}`);
            setLaunchedAgentHint(
              options?.initialTabKind === "terminal"
                ? {
                    workspaceKey: `${targetHost.hostId}:${workspaceId}`,
                    agentId: null,
                    tabKind: "terminal",
                  }
                : null,
            );
            navigate({
              kind: "workspace",
              hostId: targetHost.hostId,
              workspaceId,
            });
          }
          void refreshDirectoryMirror();
        }}
      />

      <ToastStack
        testID="shell-toast-stack"
        placement={platform.os === "ios" || platform.os === "android" ? "bottomCenter" : "bottomRight"}
        onExpandedChange={({ expanded }) => toastQueue.setExpanded(expanded)}
        onCancel={() => toastQueue.dismissNewest()}
      >
        {() =>
          toastQueue.toasts().map((item) => (
            <Toast
              testID={`shell-toast-${item.id}`}
              variant={item.variant}
              title={item.title}
              description={item.description}
              actionLabel={item.actionLabel}
              onAction={item.onAction}
              transitionStatus={item.status}
              onDismissRequest={() => {
                if (item.id === "shell-archive-undo") {
                  archiveUndo.clear();
                  setLastPopOutNotice(null);
                  setShellStatusBanner(null);
                }
                toastQueue.dismiss(item.id);
              }}
            />
          ))
        }
      </ToastStack>

    </View>
  );
}

const shellDocks = new Map<string, { ref: DockAreaRef | null }>();
const activeWindowId = () => focusedWindow()?.id ?? "main";
const shellAddProjectOpen = signal(false);
const shellAddProjectInitialPath = signal<string | undefined>(undefined);
const shellNewWorkspaceOpen = signal(false);
const shellShortcutTargets = signal<ReadonlyMap<string, ShellShortcutActions>>(new Map());
const shellShortcutTarget = () =>
  shellShortcutTargets().get(activeWindowId()) ?? shellShortcutTargets().get("main");

export function getActiveDockRef(): DockAreaRef | null {
  return shellDocks.get(activeWindowId())?.ref ?? null;
}

export function getActiveShellShortcutTarget(): ShellShortcutActions | null {
  return shellShortcutTarget() ?? null;
}

export function openShellAddProjectDialog(initialPath?: string): void {
  shellAddProjectInitialPath.set(initialPath);
  shellAddProjectOpen.set(true);
}
