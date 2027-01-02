import { locale, platform } from "nsh";
import { FileDialog } from "nsh/desktop";
import { setLocale, t } from "nsh/i18n";
import { COMMAND_IDS, GLOBAL_NON_OVERLAY_WHEN } from "./commands";
import { commandBus } from "./registry";
import { registerShellShortcuts, type ShellShortcutActions } from "./shell_shortcuts";
import { focusActiveComposer } from "../composer";
import {
  closeCommandCenter,
  openCommandCenter,
  registerOverlayFocusCapture,
} from "../components/command_center_state";
import {
  currentRoute,
  isMultiWindowSupported,
  navigate,
  type AppRoute,
} from "../router";
import {
  clearWorkspaceSelection,
  commandCenterOpen,
  focusMode,
  selectedWorkspaceIds,
  setFocusMode,
  setShellStatusBanner,
  setShowHostBadges,
  setSidebarSortMode,
  setThemePreset,
  showHostBadges,
  themePreset,
  toggleSidebar,
} from "../store";
import { requestActiveEditorSave } from "../store/editor_buffers_store";
import {
  lastNonSettingsRoute,
  setLastNonSettingsRoute,
  setNewWorkspaceProjectId,
} from "../store/shell_navigation_store";
import { markWorkspaceUnread } from "../store/workspace_attention_store";
import { setSelectedWorkspaceKey } from "../store/workspace_catalog_store";
import {
  openWorkspaceSidePaneTab,
  toggleWorkspaceSidePane,
} from "../store/workspace_tabs_store";
import { PRESET_THEME_OPTIONS, type DockAreaRef } from "../ui";

export interface DesktopShellCommandDeps {
  dockRef: () => DockAreaRef | null;
  openWindowRoute: (route: AppRoute) => void;
  shortcutTarget: () => ShellShortcutActions | null;
  openAddProject: (initialPath?: string) => void;
}

/**
 * Registers all global desktop shell commands, shell keyboard shortcuts,
 * overlay focus-capture restoration, and keymap bindings on the command bus.
 */
export function registerDesktopShellCommands(deps: DesktopShellCommandDeps): () => void {
  const activeWorkspaceActions = () => deps.shortcutTarget()?.tabs() ?? null;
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
      label: () => t("shellShortcuts.focusComposer"),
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
        const ref = deps.dockRef();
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
        const ref = deps.dockRef();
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
        setNewWorkspaceProjectId(null);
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
          deps.openAddProject(picked ?? undefined);
        } catch {
          deps.openAddProject();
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
        setLastNonSettingsRoute(cur);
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
      label: () => t("shellShortcuts.themes"),
      group: () => t("shell.commandCenter.groupAppearance"),
      shortcut: "mod+alt+t",
      when: GLOBAL_NON_OVERLAY_WHEN,
      showInPalette: false,
      run: () => {
        const index = PRESET_THEME_OPTIONS.findIndex((theme) => theme.id === themePreset());
        setThemePreset(PRESET_THEME_OPTIONS[(index + 1) % PRESET_THEME_OPTIONS.length].id);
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

  stops.push(
    registerShellShortcuts({
      workspace: () => deps.shortcutTarget()?.workspace() ?? null,
      tabs: activeWorkspaceActions,
      workspaceAt: (index, relative) => deps.shortcutTarget()?.workspaceAt(index, relative),
      openWorkspace: (workspace) => deps.shortcutTarget()?.openWorkspace(workspace),
      archive: async (workspace) => {
        await deps.shortcutTarget()?.archive(workspace);
      },
      pin: async (workspace) => {
        await deps.shortcutTarget()?.pin(workspace);
      },
      hasUndoArchive: () => deps.shortcutTarget()?.hasUndoArchive() ?? false,
      undoArchive: async () => {
        await deps.shortcutTarget()?.undoArchive();
      },
      switcher: () => deps.shortcutTarget()?.switcher() ?? null,
      saveEditor: async () => {
        await requestActiveEditorSave();
      },
      markWorkspaceUnread: async (workspace) => {
        await markWorkspaceUnread(workspace.hostId, workspace.workspaceId);
      },
    }),
  );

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
