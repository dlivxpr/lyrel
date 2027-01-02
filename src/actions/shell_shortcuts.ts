import { platform } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS as ID, indexedTabCommandId, indexedWorkspaceCommandId } from "./commands";
import { GLOBAL_NON_OVERLAY_WHEN } from "./commands";
import { commandBus, type CommandDefinition } from "./registry";
import { setSidebarOpen, sidebarOpen } from "../store";
import { voiceSessionStore } from "../voice";
import { openCommandCenter, openKeyboardShortcuts } from "../components/command_center_state";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import { setWorkspaceSidePaneOpen, toggleWorkspaceSidePane, workspaceSidePaneOpen, type WorkspaceShortcutActions } from "../store/workspace_tabs_store";
import type { WorkspaceSwitcher } from "../components/WorkspaceSwitcherHud";

export interface ShellShortcutActions {
  workspace(): DirectoryWorkspaceView | null;
  tabs(): WorkspaceShortcutActions | null;
  workspaceAt(index: number, relative?: boolean): DirectoryWorkspaceView | undefined;
  openWorkspace(workspace: DirectoryWorkspaceView): void;
  archive(workspace: DirectoryWorkspaceView): Promise<void>;
  pin(workspace: DirectoryWorkspaceView): Promise<void>;
  hasUndoArchive(): boolean;
  undoArchive(): Promise<void>;
  switcher(): WorkspaceSwitcher | null;
  saveEditor?: () => void | Promise<void>;
  markWorkspaceUnread?: (workspace: DirectoryWorkspaceView) => Promise<void>;
}

export type ShellShortcutLabelKey = Extract<Parameters<typeof t>[0], `shellShortcuts.${string}`>;

export function registerShellShortcuts(actions: ShellShortcutActions): () => void {
  const commands: CommandDefinition[] = [];
  const add = (id: string, label: ShellShortcutLabelKey, shortcut: string, run: CommandDefinition["run"], extras?: Partial<CommandDefinition>) => {
    commands.push({ id, label: () => t(label), shortcut, run, when: GLOBAL_NON_OVERLAY_WHEN, ...extras });
  };
  const workspaceAvailable = () => !actions.workspace();
  const tabsAvailable = () => !actions.tabs();
  const composerAvailable = () => !actions.tabs()?.activeComposer();
  const notEditing = { when: "notEditing", overFocused: true } as const;
  const alwaysOverFocused = { when: "always", overFocused: true } as const;
  const web = platform.os === "web";
  add(ID.commandCenterFiles, "shellShortcuts.files", "mod+p", () => openCommandCenter("all", "files"), { when: "!terminal && !browser_guest", disabled: tabsAvailable, showInPalette: false, keyOptions: alwaysOverFocused });
  add(ID.commandCenterArchived, "shellShortcuts.archived", "mod+y", () => openCommandCenter("archived"), { when: "!terminal && !browser_guest", showInPalette: false, keyOptions: { overFocused: true } });
  add(ID.keyboardShortcuts, "shellShortcuts.keyboardShortcuts", "shift+/", openKeyboardShortcuts, { keyOptions: notEditing });
  add(ID.workspaceArchiveUndo, "shellShortcuts.undoArchive", "mod+z", actions.undoArchive, { disabled: () => !actions.hasUndoArchive(), keyOptions: notEditing });
  add(ID.workspacePin, "shellShortcuts.pinWorkspace", "mod+shift+p", async () => {
    const workspace = actions.workspace();
    if (workspace) await actions.pin(workspace);
  }, { disabled: workspaceAvailable, keyOptions: alwaysOverFocused });
  add(ID.workspaceArchive, "shellShortcuts.archiveWorkspace", "mod+shift+backspace", async () => {
    const workspace = actions.workspace();
    if (workspace) await actions.archive(workspace);
  }, { disabled: workspaceAvailable, keyOptions: alwaysOverFocused });
  const switchOptions: Partial<CommandDefinition> = { when: "(!overlay || workspace_switcher) && !browser_guest", keyOptions: { repeat: true, overFocused: true }, disabled: () => !actions.switcher() || !actions.workspaceAt(0), showInPalette: false };
  add(ID.workspaceMruNext, "shellShortcuts.switchWorkspace", web ? "alt+`" : "ctrl+tab", () => actions.switcher()?.step(1), switchOptions);
  add(ID.workspaceMruPrevious, "shellShortcuts.switchWorkspaceReverse", web ? "alt+shift+`" : "ctrl+shift+tab", () => actions.switcher()?.step(-1), switchOptions);
  const routeIndex = (index: number, relative?: boolean) => {
    const workspace = actions.workspaceAt(index, relative);
    if (workspace) actions.openWorkspace(workspace);
  };
  add(ID.workspacePrevious, "shellShortcuts.previousWorkspace", web ? "alt+[" : "mod+[", () => routeIndex(-1, true), { showInPalette: false, keyOptions: alwaysOverFocused });
  add(ID.workspaceNext, "shellShortcuts.nextWorkspace", web ? "alt+]" : "mod+]", () => routeIndex(1, true), { showInPalette: false, keyOptions: alwaysOverFocused });
  add(ID.tabNew, "shellShortcuts.newTab", "mod+t", () => actions.tabs()?.showNewTabMenu(), { disabled: tabsAvailable, keyOptions: alwaysOverFocused });
  add(ID.agentNewTab, "shellShortcuts.agentTab", "mod+shift+a", () => actions.tabs()?.newAgent(), { disabled: tabsAvailable, showInPalette: false, keyOptions: alwaysOverFocused });
  add(ID.tabClose, "shellShortcuts.closeTab", web ? "alt+shift+w" : "mod+w", () => actions.tabs()?.closeTab(), { disabled: () => !actions.tabs()?.tabCount(), keyOptions: alwaysOverFocused });
  add(ID.tabReopen, "shellShortcuts.reopenTab", web ? "alt+shift+t" : "mod+shift+t", () => actions.tabs()?.reopenTab(), { disabled: () => !actions.tabs()?.hasClosedTab(), keyOptions: alwaysOverFocused });
  add(ID.tabPrevious, "shellShortcuts.previousTab", "alt+shift+[", () => actions.tabs()?.selectTab(-1, true), { disabled: tabsAvailable, showInPalette: false, keyOptions: alwaysOverFocused });
  add(ID.tabNext, "shellShortcuts.nextTab", "alt+shift+]", () => actions.tabs()?.selectTab(1, true), { disabled: tabsAvailable, showInPalette: false, keyOptions: alwaysOverFocused });
  add(ID.browserNewTab, "shellShortcuts.browserTab", "mod+shift+b", () => actions.tabs()?.openBrowser(), { disabled: tabsAvailable, keyOptions: alwaysOverFocused });
  add(ID.diffNewTab, "shellShortcuts.diffTab", "mod+shift+g", () => actions.tabs()?.openDiff(), { disabled: tabsAvailable, keyOptions: alwaysOverFocused });
  add(ID.fileNewTab, "shellShortcuts.fileTab", "mod+shift+e", () => actions.tabs()?.openEditor(), { disabled: tabsAvailable, keyOptions: alwaysOverFocused });
  add(ID.editorSave, "shellShortcuts.editorSave", "mod+s", () => actions.saveEditor?.(), {
    disabled: () => !actions.saveEditor,
    keyOptions: alwaysOverFocused,
  });
  commands.push({
    id: ID.workspaceMarkUnread,
    label: () => t("shellShortcuts.workspaceMarkUnread"),
    when: GLOBAL_NON_OVERLAY_WHEN,
    disabled: () => workspaceAvailable() || !actions.markWorkspaceUnread,
    showInPalette: true,
    run: async () => {
      const workspace = actions.workspace();
      if (workspace && actions.markWorkspaceUnread) {
        await actions.markWorkspaceUnread(workspace);
      }
    },
  });
  add(ID.dockToggleRight, "shellShortcuts.toggleSidePane", "mod+e", toggleWorkspaceSidePane, { disabled: tabsAvailable, keyOptions: alwaysOverFocused });
  add(ID.dockToggleLeft, "shellShortcuts.toggleBothPanes", "mod+.", () => {
    const next = !(sidebarOpen() || workspaceSidePaneOpen());
    setSidebarOpen(next);
    setWorkspaceSidePaneOpen(next);
  }, { disabled: tabsAvailable, keyOptions: alwaysOverFocused });
  add(ID.composerModel, "shellShortcuts.models", "mod+/", () => {
    const composer = actions.tabs()?.activeComposer();
    if (composer?.openModelPicker?.()) return;
    openCommandCenter("all", "models");
  }, { disabled: composerAvailable, showInPalette: false, keyOptions: alwaysOverFocused });
  add(ID.composerThinking, "shellShortcuts.switchThinking", "mod+shift+/", () => actions.tabs()?.activeComposer()?.cycleOption("thinking"), { disabled: composerAvailable, keyOptions: alwaysOverFocused });
  add(ID.composerMode, "shellShortcuts.switchMode", "shift+tab", () => actions.tabs()?.activeComposer()?.cycleOption("mode"), { when: `${GLOBAL_NON_OVERLAY_WHEN} && composer_focused`, disabled: composerAvailable, keyOptions: alwaysOverFocused });
  add(ID.composerVoice, "shellShortcuts.voice", "mod+shift+d", () => actions.tabs()?.activeComposer()?.openVoice(), { disabled: composerAvailable, keyOptions: alwaysOverFocused });
  add(ID.composerDictation, "shellShortcuts.dictation", "mod+d", () => actions.tabs()?.activeComposer()?.toggleDictation(), { disabled: () => !actions.tabs()?.activeComposer()?.canDictate(), keyOptions: alwaysOverFocused });
  add(ID.voiceMute, "shellShortcuts.mute", "space", () => voiceSessionStore.toggleMute(), { when: "!terminal && !browser_guest", disabled: () => !voiceSessionStore.isActive(), keyOptions: { when: "notEditing", overFocused: "pointer" }, showInPalette: false });
  for (let index = 0; index < 9; index++) {
    const number = `${index + 1}`;
    commands.push({
      id: indexedWorkspaceCommandId(index + 1), label: () => t("shellShortcuts.workspaceNumber", { number }), shortcut: `${web ? "alt" : "mod"}+${number}`,
      when: GLOBAL_NON_OVERLAY_WHEN, disabled: () => !actions.workspaceAt(index), showInPalette: false, keyOptions: alwaysOverFocused, run: () => routeIndex(index),
    });
    if (!web) commands.push({
      id: indexedTabCommandId(index + 1), label: () => t("shellShortcuts.tabNumber", { number }), shortcut: `alt+${number}`,
      when: GLOBAL_NON_OVERLAY_WHEN, disabled: () => (actions.tabs()?.tabCount() ?? 0) <= index, showInPalette: false, keyOptions: alwaysOverFocused, run: () => actions.tabs()?.selectTab(index),
    });
  }
  const stops = commands.map((command) => commandBus.registerCommand(command));
  return () => { for (const stop of stops.reverse()) stop(); };
}
