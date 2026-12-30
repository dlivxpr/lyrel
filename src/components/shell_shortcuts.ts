import { platform } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS as ID, indexedTabCommandId, indexedWorkspaceCommandId } from "../actions/commands";
import { commandBus, GLOBAL_NON_OVERLAY_WHEN, type CommandDefinition } from "../actions";
import { setSidebarOpen, sidebarOpen } from "../store";
import { voiceSessionStore } from "../voice";
import { openCommandCenter, openKeyboardShortcuts } from "./command_center_state";
import type { DirectoryWorkspaceView } from "./directory_state";
import { setWorkspaceSidePaneOpen, toggleWorkspaceSidePane, workspaceSidePaneOpen, type WorkspaceShortcutActions } from "./WorkspaceScreen";
import type { WorkspaceSwitcher } from "./WorkspaceSwitcherHud";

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
}

type ShortcutLabelKey = Extract<Parameters<typeof t>[0], `shortcutsV23.${string}`>;

export function registerV23ShellShortcuts(actions: ShellShortcutActions): () => void {
  const commands: CommandDefinition[] = [];
  const add = (id: string, label: ShortcutLabelKey, shortcut: string, run: CommandDefinition["run"], extras?: Partial<CommandDefinition>) => {
    commands.push({ id, label: () => t(label), shortcut, run, when: GLOBAL_NON_OVERLAY_WHEN, ...extras });
  };
  const workspaceAvailable = () => !actions.workspace();
  const tabsAvailable = () => !actions.tabs();
  const composerAvailable = () => !actions.tabs()?.activeComposer();
  const notEditing = { when: "notEditing" } as const;
  const web = platform.os === "web";
  add(ID.commandCenterFiles, "shortcutsV23.files", "mod+p", () => openCommandCenter("all", "files"), { when: "!terminal && !browser_guest", disabled: tabsAvailable, showInPalette: false });
  add(ID.commandCenterArchived, "shortcutsV23.archived", "mod+y", () => openCommandCenter("archived"), { when: "!terminal && !browser_guest", showInPalette: false });
  add(ID.keyboardShortcuts, "shortcutsV23.keyboardShortcuts", "shift+/", openKeyboardShortcuts, { keyOptions: notEditing });
  add(ID.workspaceArchiveUndo, "shortcutsV23.undoArchive", "mod+z", actions.undoArchive, { disabled: () => !actions.hasUndoArchive(), keyOptions: notEditing });
  add(ID.workspacePin, "shortcutsV23.pinWorkspace", "mod+shift+p", async () => {
    const workspace = actions.workspace();
    if (workspace) await actions.pin(workspace);
  }, { disabled: workspaceAvailable });
  add(ID.workspaceArchive, "shortcutsV23.archiveWorkspace", "mod+shift+backspace", async () => {
    const workspace = actions.workspace();
    if (workspace) await actions.archive(workspace);
  }, { disabled: workspaceAvailable });
  const switchOptions: Partial<CommandDefinition> = { when: "(!overlay || workspace_switcher) && !browser_guest", keyOptions: { repeat: true, overFocused: true }, disabled: () => !actions.switcher() || !actions.workspaceAt(0), showInPalette: false };
  add(ID.workspaceMruNext, "shortcutsV23.switchWorkspace", web ? "alt+`" : "ctrl+tab", () => actions.switcher()?.step(1), switchOptions);
  add(ID.workspaceMruPrevious, "shortcutsV23.switchWorkspaceReverse", web ? "alt+shift+`" : "ctrl+shift+tab", () => actions.switcher()?.step(-1), switchOptions);
  const routeIndex = (index: number, relative?: boolean) => {
    const workspace = actions.workspaceAt(index, relative);
    if (workspace) actions.openWorkspace(workspace);
  };
  add(ID.workspacePrevious, "shortcutsV23.previousWorkspace", web ? "alt+[" : "mod+[", () => routeIndex(-1, true), { showInPalette: false });
  add(ID.workspaceNext, "shortcutsV23.nextWorkspace", web ? "alt+]" : "mod+]", () => routeIndex(1, true), { showInPalette: false });
  add(ID.tabNew, "shortcutsV23.newTab", "mod+t", () => actions.tabs()?.showNewTabMenu(), { disabled: tabsAvailable });
  add(ID.agentNewTab, "shortcutsV23.agentTab", "mod+shift+a", () => actions.tabs()?.newAgent(), { disabled: tabsAvailable, showInPalette: false });
  add(ID.tabClose, "shortcutsV23.closeTab", web ? "alt+shift+w" : "mod+w", () => actions.tabs()?.closeTab(), { disabled: () => !actions.tabs()?.tabCount() });
  add(ID.tabReopen, "shortcutsV23.reopenTab", web ? "alt+shift+t" : "mod+shift+t", () => actions.tabs()?.reopenTab(), { disabled: () => !actions.tabs()?.hasClosedTab() });
  add(ID.tabPrevious, "shortcutsV23.previousTab", "alt+shift+[", () => actions.tabs()?.selectTab(-1, true), { disabled: tabsAvailable, showInPalette: false });
  add(ID.tabNext, "shortcutsV23.nextTab", "alt+shift+]", () => actions.tabs()?.selectTab(1, true), { disabled: tabsAvailable, showInPalette: false });
  add(ID.browserNewTab, "shortcutsV23.browserTab", "mod+shift+b", () => actions.tabs()?.openBrowser(), { disabled: tabsAvailable });
  add(ID.diffNewTab, "shortcutsV23.diffTab", "mod+shift+g", () => actions.tabs()?.openDiff(), { disabled: tabsAvailable });
  add(ID.fileNewTab, "shortcutsV23.fileTab", "mod+shift+e", () => actions.tabs()?.openEditor(), { disabled: tabsAvailable });
  add(ID.dockToggleRight, "shortcutsV23.toggleSidePane", "mod+e", toggleWorkspaceSidePane, { disabled: tabsAvailable });
  add(ID.dockToggleLeft, "shortcutsV23.toggleBothPanes", "mod+.", () => {
    const next = !(sidebarOpen() || workspaceSidePaneOpen());
    setSidebarOpen(next);
    setWorkspaceSidePaneOpen(next);
  }, { disabled: tabsAvailable });
  add(ID.composerModel, "shortcutsV23.models", "mod+/", () => {
    const composer = actions.tabs()?.activeComposer();
    if (composer?.openModelPicker?.()) return;
    openCommandCenter("all", "models");
  }, { disabled: composerAvailable, showInPalette: false });
  add(ID.composerThinking, "shortcutsV23.switchThinking", "mod+shift+/", () => actions.tabs()?.activeComposer()?.cycleOption("thinking"), { disabled: composerAvailable });
  add(ID.composerMode, "shortcutsV23.switchMode", "shift+tab", () => actions.tabs()?.activeComposer()?.cycleOption("mode"), { when: `${GLOBAL_NON_OVERLAY_WHEN} && composer_focused`, disabled: composerAvailable, keyOptions: { when: "always", overFocused: true } });
  add(ID.composerVoice, "shortcutsV23.voice", "mod+shift+d", () => actions.tabs()?.activeComposer()?.openVoice(), { disabled: composerAvailable });
  add(ID.composerDictation, "shortcutsV23.dictation", "mod+d", () => actions.tabs()?.activeComposer()?.toggleDictation(), { disabled: () => !actions.tabs()?.activeComposer()?.canDictate() });
  add(ID.voiceMute, "shortcutsV23.mute", "space", () => voiceSessionStore.toggleMute(), { when: "!terminal && !browser_guest", disabled: () => !voiceSessionStore.isActive(), keyOptions: { when: "notEditing", overFocused: "pointer" }, showInPalette: false });
  for (let index = 0; index < 9; index++) {
    const number = `${index + 1}`;
    commands.push({
      id: indexedWorkspaceCommandId(index + 1), label: () => t("shortcutsV23.workspaceNumber", { number }), shortcut: `${web ? "alt" : "mod"}+${number}`,
      when: GLOBAL_NON_OVERLAY_WHEN, disabled: () => !actions.workspaceAt(index), showInPalette: false, run: () => routeIndex(index),
    });
    if (!web) commands.push({
      id: indexedTabCommandId(index + 1), label: () => t("shortcutsV23.tabNumber", { number }), shortcut: `alt+${number}`,
      when: GLOBAL_NON_OVERLAY_WHEN, disabled: () => (actions.tabs()?.tabCount() ?? 0) <= index, showInPalette: false, run: () => actions.tabs()?.selectTab(index),
    });
  }
  const stops = commands.map((command) => commandBus.registerCommand(command));
  return () => { for (const stop of stops.reverse()) stop(); };
}
