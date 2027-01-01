import { signal } from "nsh";
import { focusedWindow } from "nsh/desktop";
import { commandCenterOpen, setCommandCenterOpen } from "../store";

export const COMMAND_CENTER_TABS = ["all", "workspaces", "archived", "actions"] as const;
export type CommandCenterTab = typeof COMMAND_CENTER_TABS[number];
export type CommandCenterChild = "files" | "models" | "themes" | "plugins";

export const paletteRequest = signal<{ windowId: string; tab: CommandCenterTab; child?: CommandCenterChild }>({ windowId: "main", tab: "all" });
export const shortcutsDialogWindow = signal<string | null>(null);

let focusRestoreHandler: (() => void) | null = null;
let focusCaptureProvider: (() => (() => void) | null) | null = null;

/** Registers a provider invoked when an overlay opens to capture a focus-restoration callback. */
export function registerOverlayFocusCapture(provider: () => (() => void) | null): () => void {
  focusCaptureProvider = provider;
  return () => {
    if (focusCaptureProvider === provider) {
      focusCaptureProvider = null;
    }
  };
}

export function captureOverlayFocusRestore(): void {
  focusRestoreHandler = focusCaptureProvider?.() ?? null;
}

export function takeOverlayFocusRestore(): (() => void) | null {
  const fn = focusRestoreHandler;
  focusRestoreHandler = null;
  return fn;
}

export function clearOverlayFocusRestore(): void {
  focusRestoreHandler = null;
}

export function openCommandCenter(tab: CommandCenterTab = "all", child?: CommandCenterChild, windowId = focusedWindow()?.id ?? "main"): void {
  if (!commandCenterOpen()) {
    captureOverlayFocusRestore();
  }
  paletteRequest.set({ windowId, tab, child });
  setCommandCenterOpen(true);
}

export function closeCommandCenter(restoreFocus = true): void {
  if (!commandCenterOpen()) return;
  setCommandCenterOpen(false);
  if (restoreFocus) {
    const restore = takeOverlayFocusRestore();
    if (restore) {
      queueMicrotask(restore);
    }
  } else {
    clearOverlayFocusRestore();
  }
}

export function openKeyboardShortcuts(): void {
  if (shortcutsDialogWindow() === null) {
    captureOverlayFocusRestore();
  }
  shortcutsDialogWindow.set(focusedWindow()?.id ?? "main");
}

export function closeKeyboardShortcuts(restoreFocus = true): void {
  if (shortcutsDialogWindow() === null) return;
  shortcutsDialogWindow.set(null);
  if (restoreFocus) {
    const restore = takeOverlayFocusRestore();
    if (restore) {
      queueMicrotask(restore);
    }
  } else {
    clearOverlayFocusRestore();
  }
}
