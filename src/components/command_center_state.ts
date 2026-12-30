import { signal } from "nsh";
import { focusedWindow } from "nsh/desktop";
import { setCommandCenterOpen } from "../store";

export const COMMAND_CENTER_TABS = ["all", "workspaces", "archived", "actions"] as const;
export type CommandCenterTab = typeof COMMAND_CENTER_TABS[number];
export type CommandCenterChild = "files" | "models" | "themes" | "plugins";

export const paletteRequest = signal<{ windowId: string; tab: CommandCenterTab; child?: CommandCenterChild }>({ windowId: "main", tab: "all" });
export const shortcutsDialogWindow = signal<string | null>(null);

export function openCommandCenter(tab: CommandCenterTab = "all", child?: CommandCenterChild, windowId = focusedWindow()?.id ?? "main"): void {
  paletteRequest.set({ windowId, tab, child });
  setCommandCenterOpen(true);
}

export function openKeyboardShortcuts(): void {
  shortcutsDialogWindow.set(focusedWindow()?.id ?? "main");
}
