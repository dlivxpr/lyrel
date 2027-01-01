import {
  cleanup,
  computed,
  effect,
  lifecycle,
  locale,
  platform,
  signal,
  Text,
  untracked,
  View,
  type JSX,
  type Point,
} from "nsh";
import { currentWindow, FileDialog, focusedWindow, isAvailable as desktopAvailable, Window } from "nsh/desktop";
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
import { requestActiveEditorSave } from "../editor/EditorPanel";
import { PluginScreenHost, PluginsGalleryScreen } from "../plugins";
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
  commandCenterOpen,
  focusMode,
  setFocusMode,
  manualWorkspaceOrder,
  sidebarSortMode,
  sortSidebarWorkspaces,
  themePreset,
  setLastPopOutNotice,
  setShellStatusBanner,
  setShowHostBadges,
  setSidebarOpen,
  setSidebarSortMode,
  clearWorkspaceSelection,
  selectedWorkspaceIds,
  setThemePreset,
  shellStatusBanner,
  showHostBadges,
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
  PASEO_THEME_OPTIONS,
  ResizablePanel,
  ResizablePanelGroup,
  Toast,
  ToastStack,
  WindowDragBar,
  type DockAreaRef,
} from "../ui";
import { hydrateUsagePrefs, UsageModal } from "../usage";
import { DesktopRealtimeVoiceHost, voiceSessionStore } from "../voice";
import { CommandCenter } from "./CommandCenter";
import { closeCommandCenter, openCommandCenter, registerOverlayFocusCapture } from "./command_center_state";
import { KeyboardShortcutsDialog } from "./KeyboardShortcutsDialog";
import { registerV23ShellShortcuts, type ShellShortcutActions } from "./shell_shortcuts";
import { createWorkspaceSwitcher, WorkspaceSwitcherHud } from "./WorkspaceSwitcherHud";
import { recordWorkspaceVisit, workspaceKey } from "../store/workspace_mru_store";
import {
  clearWorkspaceAttention,
  findWorkspaceByIds,
  hostsMirror,
  markWorkspaceUnread,
  projectsMirror,
  refreshDirectoryMirror,
  selectedWorkspaceKey,
  setSelectedWorkspaceKey,
  workspaceAttentionSignal,
  workspacesMirror,
  type DirectoryProjectView,
  type DirectoryWorkspaceView,
} from "./directory_state";
import { ImportSessionSheet } from "./ImportSessionSheet";
import { NewWorkspaceScreen, type NewWorkspaceLaunchedEvent } from "./NewWorkspaceScreen";
import { ProjectEditSheet } from "./ProjectEditSheet";
import { Sidebar } from "./Sidebar";
import { WelcomeScreen } from "./WelcomeScreen";
import { runSafeArchiveWorkspaceFlow } from "./WorkspaceArchiveFlow";
import {
  openWorkspaceSidePaneTab,
  toggleWorkspaceSidePane,
  WorkspaceScreen,
  type WorkspaceShortcutActions,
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
      run: (_payload, source) => {
        if (source === "shortcut" && commandCenterOpen()) {
          closeCommandCenter(true);
          return;
        }
        openCommandCenter();
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.composerFocus,
      label: () => t("shortcutsV23.focusComposer"),
      group: () => t("shell.commandCenter.groupNavigation"),
      shortcut: "mod+l",
      when: GLOBAL_NON_OVERLAY_WHEN,
      disabled: () => !activeWorkspaceActions()?.activeComposer(),
      run: () => activeWorkspaceActions()?.activeComposer()?.focus(),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarToggle,
      label: () => t("shell.menu.toggleSidebar"),
      group: () => t("shell.commandCenter.groupLayout"),
      shortcut: "mod+b",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        if (commandCenterOpen()) return;
        toggleSidebar();
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.focusModeToggle,
      label: () => t("shell.menu.focusMode"),
      group: () => t("shell.commandCenter.groupLayout"),
      shortcut: "mod+shift+f",
      when: "!overlay",
      checked: () => focusMode(),
      run: () => setFocusMode(!focusMode()),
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
      id: COMMAND_IDS.workspaceSelectionClear,
      label: () => t("shell.sidebar.clearSelection"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      shortcut: "escape",
      when: GLOBAL_NON_OVERLAY_WHEN,
      disabled: () => selectedWorkspaceIds().length === 0,
      run: () => clearWorkspaceSelection(),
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
        const actions = activeWorkspaceActions();
        if (actions) {
          actions.splitActiveSide();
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
      shortcut: platform.os === "macos" ? "ctrl+shift+`" : "mod+j",
      when: "!overlay && !browser_guest",
      disabled: () => !activeWorkspaceActions(),
      run: () => activeWorkspaceActions()?.openTerminal(),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.terminalNewSidePane,
      label: () => t("terminal.openSidePane"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const actions = activeWorkspaceActions();
        if (actions) {
          actions.splitTerminalSide();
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
      shortcut: "mod+shift+enter",
      when: GLOBAL_NON_OVERLAY_WHEN,
      disabled: () => !activeWorkspaceActions(),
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
      shortcut: "mod+o",
      when: GLOBAL_NON_OVERLAY_WHEN,
      disabled: () => !isMultiWindowSupported(),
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
        if (cur.kind === "settings") {
          navigate(lastNonSettingsRoute());
          return;
        }
        lastNonSettingsRouteSignal.set(cur);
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
      id: "nav.plugins",
      label: () => t("sidebar.plugins.title"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => navigate({ kind: "plugins" }),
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
      label: () => t("shortcutsV23.themes"),
      group: () => t("shell.commandCenter.groupAppearance"),
      shortcut: "mod+alt+t",
      when: GLOBAL_NON_OVERLAY_WHEN,
      showInPalette: false,
      run: () => {
        const index = PASEO_THEME_OPTIONS.findIndex((theme) => theme.id === themePreset());
        setThemePreset(PASEO_THEME_OPTIONS[(index + 1) % PASEO_THEME_OPTIONS.length].id);
      },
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

  stops.push(registerV23ShellShortcuts({
    workspace: () => shellShortcutTarget()?.workspace() ?? null,
    tabs: activeWorkspaceActions,
    workspaceAt: (index, relative) => shellShortcutTarget()?.workspaceAt(index, relative),
    openWorkspace: (workspace) => shellShortcutTarget()?.openWorkspace(workspace),
    archive: async (workspace) => { await shellShortcutTarget()?.archive(workspace); },
    pin: async (workspace) => { await shellShortcutTarget()?.pin(workspace); },
    hasUndoArchive: () => shellShortcutTarget()?.hasUndoArchive() ?? false,
    undoArchive: async () => { await shellShortcutTarget()?.undoArchive(); },
    switcher: () => shellShortcutTarget()?.switcher() ?? null,
    saveEditor: async () => { await requestActiveEditorSave(); },
    markWorkspaceUnread: async (workspace) => {
      await markWorkspaceUnread(workspace.hostId, workspace.workspaceId);
    },
  }));
  stops.push(
    registerOverlayFocusCapture(() => {
      const ctx = commandBus.context();
      if (ctx.composer_focused || ctx.composer) {
        return () => {
          const activeComposer = activeWorkspaceActions()?.activeComposer();
          if (activeComposer) {
            activeComposer.focus();
          } else {
            focusActiveComposer();
          }
        };
      }
      return null;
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
    smoothWheel: true,
  });
  setShellStatusBanner(
    t("shell.actions.windowOpened", { route: formatRoutePath(route) }),
  );
  return true;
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
  const undoArchiveBusy = signal(false);
  const toastQueue = createToastQueue({ limit: 4, defaultTimeout: 4500 });
  effect(() => {
    const notice = lastPopOutNotice() ?? shellStatusBanner();
    if (!notice) return;
    const hasUndo = Boolean(lastUndoArchive());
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
  const lastUndoArchive = signal<{
    hostId: string;
    workspaceId: string;
    name: string;
  } | null>(null);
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
      launchedAgentHintSignal.set(null);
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
    forceNewWorkspaceOnEmptyHosts.set(true);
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
    const targetKey = `${ws.hostId}:${ws.workspaceId}`;
    const activeWs = resolveActiveWorkspace(activeRoute());
    const viewingTarget =
      (activeWs && `${activeWs.hostId}:${activeWs.workspaceId}` === targetKey) ||
      selectedWorkspaceKey() === targetKey;
    if (viewingTarget) {
      setSelectedWorkspaceKey(null);
      if (props.windowRoute) {
        localRoute.set({ kind: "home" });
      } else {
        navigate({ kind: "home" });
      }
      // Allow WorkspaceScreen to unmount and release Windows file/watcher handles before archiving.
      await new Promise((r) => setTimeout(r, 180));
    }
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
      const stillActiveWs = resolveActiveWorkspace(activeRoute());
      const stillViewingTarget =
        (stillActiveWs && `${stillActiveWs.hostId}:${stillActiveWs.workspaceId}` === targetKey) ||
        selectedWorkspaceKey() === targetKey;
      if (stillViewingTarget) {
        setSelectedWorkspaceKey(null);
        if (props.windowRoute) {
          localRoute.set({ kind: "home" });
        } else {
          navigate({ kind: "home" });
        }
      }
      if (lastUndoArchive()?.workspaceId !== ws.workspaceId) {
        lastUndoArchive.set({
          hostId: ws.hostId,
          workspaceId: ws.workspaceId,
          name: ws.title ?? ws.displayName,
        });
      }
      await refreshDirectoryMirror();
    }
  };

  const handleUndoLastArchive = async () => {
    const pending = lastUndoArchive();
    if (!pending || undoArchiveBusy()) return;
    undoArchiveBusy.set(true);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(pending.hostId);
      await api.unarchiveWorkspace(pending.workspaceId);
      if (lastUndoArchive() === pending) lastUndoArchive.set(null);
      setShellStatusBanner(
        t("shell.archive.undoSuccess", { name: pending.name }),
      );
      await refreshDirectoryMirror();
    } catch (err) {
      setShellStatusBanner(String(err));
    } finally {
      api?.dispose();
      undoArchiveBusy.set(false);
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
    archive: handleArchiveWorkspace,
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
    hasUndoArchive: () => lastUndoArchive() !== null && !undoArchiveBusy(),
    undoArchive: handleUndoLastArchive,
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
                safeLeft
                safeRight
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
                safeLeft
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
                onArchiveWorkspace={(ws) => void handleArchiveWorkspace(ws)}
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
                      safeLeft
                      safeRight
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
                          <WindowDragBar safeLeft safeRight class="justify-between">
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
                          getMatchedHint={() => launchedAgentHintSignal()}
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
                            void handleArchiveWorkspace(ws)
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

      <CommandCenter
        onOpenWorkspace={openWorkspace}
        activeWorkspace={() => resolveActiveWorkspace(activeRoute())}
        onOpenFile={(path) => workspaceActions()?.openEditor(path)}
        modelChoices={() => workspaceActions()?.activeComposer()?.modelChoices() ?? []}
        onRestored={(hostId, workspaceId) => {
          const pending = lastUndoArchive();
          if (pending?.hostId === hostId && pending.workspaceId === workspaceId) lastUndoArchive.set(null);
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
            newWorkspaceProjectIdSignal.set(projectId);
          }
          setShellStatusBanner(
            t("composerDeep.addProjectSuccess", { name: displayName ?? cwd }),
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
        onWorkspaceCreated={({ workspaceId, title, cwd, options, metadata }) => {
          const targetHost = resolveTargetHost(newWorkspaceHostIdSignal());
          newWorkspaceOpen.set(false);
          const customBanner =
            typeof metadata?.statusBanner === "string" && metadata.statusBanner.trim()
              ? metadata.statusBanner.trim()
              : typeof options?.statusBanner === "string" && options.statusBanner.trim()
                ? options.statusBanner.trim()
                : null;
          setShellStatusBanner(
            customBanner ??
              t("composerDeep.newWorkspaceProgressCreated", {
                name: title ?? cwd,
              }),
          );
          if (targetHost && workspaceId && options?.autoNavigate !== false) {
            setSelectedWorkspaceKey(`${targetHost.hostId}:${workspaceId}`);
            launchedAgentHintSignal.set(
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
                  lastUndoArchive.set(null);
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
const activeWorkspaceActions = () => shellShortcutTarget()?.tabs() ?? null;

export function getActiveDockRef(): DockAreaRef | null {
  return shellDocks.get(activeWindowId())?.ref ?? null;
}
