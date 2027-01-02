import { keymap, platform } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import { terminalFindShortcut } from "../components/terminal_utils";

const focusedTerminalPanes = new Set<string>();
const terminalPaneFindHandlers = new Map<string, () => void>();
const terminalPaneNewTabHandlers = new Map<string, () => void>();
const terminalPaneCopyHandlers = new Map<string, () => void>();
const terminalPanePasteHandlers = new Map<string, () => void>();
let nextTerminalPaneSeq = 0;
let lastFocusedTerminalPaneId: string | null = null;
let unregisterTerminalFindCommand: (() => void) | null = null;
let unregisterTerminalNewTabCommand: (() => void) | null = null;
let unregisterTerminalClipboardShortcuts: (() => void) | null = null;
let unbindTerminalCommandsKeymap: (() => void) | null = null;

function dispatchPreferredPane(handlers: Map<string, () => void>): void {
  const focusedIds = Array.from(focusedTerminalPanes);
  const preferred =
    focusedIds[focusedIds.length - 1] ??
    (lastFocusedTerminalPaneId && handlers.has(lastFocusedTerminalPaneId)
      ? lastFocusedTerminalPaneId
      : undefined);
  if (preferred) {
    handlers.get(preferred)?.();
    return;
  }
  const allIds = Array.from(handlers.keys());
  const fallback = allIds[allIds.length - 1];
  if (fallback) {
    handlers.get(fallback)?.();
  }
}

export interface TerminalFocusShortcutRegistration {
  readonly paneId: string;
  setFocused: (active: boolean) => void;
  dispose: () => void;
}

export interface TerminalFocusShortcutHandlers {
  onToggleFind: () => void;
  onNewTab: () => void;
  onCopy: () => void;
  onPaste: () => void;
  isDisposed: () => boolean;
  isFocused: () => boolean;
  isFindOpen: () => boolean;
  onFocusedChange: (active: boolean) => void;
}

/**
 * Coordinates focus context flags (`commandBus` `"terminal"` flag) and shared
 * `terminalFind`, `terminalNewTab`, `ctrl+shift+c`, and `ctrl+shift+v` shortcuts
 * across all mounted `TerminalPane` instances.
 */
export function registerTerminalFocusShortcuts(
  handlers: TerminalFocusShortcutHandlers,
): TerminalFocusShortcutRegistration {
  const paneId = `terminal-pane-${++nextTerminalPaneSeq}`;

  const setFocused = (active: boolean) => {
    if (active) {
      focusedTerminalPanes.add(paneId);
      lastFocusedTerminalPaneId = paneId;
    } else {
      focusedTerminalPanes.delete(paneId);
    }
    handlers.onFocusedChange(active);
    commandBus.setContextFlag("terminal", focusedTerminalPanes.size > 0);
  };

  terminalPaneFindHandlers.set(paneId, handlers.onToggleFind);
  if (!unregisterTerminalFindCommand) {
    unregisterTerminalFindCommand = commandBus.registerCommand({
      id: COMMAND_IDS.terminalFind,
      label: () => t("terminal.findToggle"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      shortcut: terminalFindShortcut(platform.os),
      when: "terminal && !overlay && !browser_guest",
      keyOptions: { when: "always", overFocused: true },
      run: () => dispatchPreferredPane(terminalPaneFindHandlers),
    });
    unbindTerminalCommandsKeymap = commandBus.bindKeymap();
  }

  terminalPaneNewTabHandlers.set(paneId, handlers.onNewTab);
  const existingNewTabDef = commandBus.getCommand(COMMAND_IDS.terminalNewTab);
  let stopFocusedNewTabBridge: (() => void) | null = null;
  if (!existingNewTabDef && !unregisterTerminalNewTabCommand) {
    unregisterTerminalNewTabCommand = commandBus.registerCommand({
      id: COMMAND_IDS.terminalNewTab,
      label: () => t("terminal.openTab"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      shortcut: platform.os === "macos" ? "ctrl+shift+`" : "mod+j",
      when: "!overlay && !browser_guest",
      keyOptions: { when: "always", overFocused: true },
      run: () => dispatchPreferredPane(terminalPaneNewTabHandlers),
    });
    if (!unbindTerminalCommandsKeymap) {
      unbindTerminalCommandsKeymap = commandBus.bindKeymap();
    }
  } else if (existingNewTabDef && !existingNewTabDef.keyOptions?.overFocused) {
    const boundShortcut = commandBus.effectiveShortcut(existingNewTabDef);
    if (boundShortcut && !boundShortcut.includes(" ")) {
      stopFocusedNewTabBridge = keymap.bind(
        boundShortcut,
        () => {
          if (handlers.isDisposed() || !handlers.isFocused() || handlers.isFindOpen()) return;
          void commandBus.execute(COMMAND_IDS.terminalNewTab, "shortcut");
        },
        { when: "always", overFocused: true },
      );
    }
  }

  terminalPaneCopyHandlers.set(paneId, handlers.onCopy);
  terminalPanePasteHandlers.set(paneId, handlers.onPaste);
  if (!unregisterTerminalClipboardShortcuts) {
    const dispatchFocused = (map: Map<string, () => void>) => {
      if (focusedTerminalPanes.size === 0 || commandBus.context().overlay) return;
      const focusedIds = Array.from(focusedTerminalPanes);
      const preferred = focusedIds[focusedIds.length - 1];
      if (preferred) {
        map.get(preferred)?.();
      }
    };
    const stopC = keymap.bind(
      "ctrl+shift+c",
      () => dispatchFocused(terminalPaneCopyHandlers),
      { scope: "app", when: "always", overFocused: true },
    );
    const stopV = keymap.bind(
      "ctrl+shift+v",
      () => dispatchFocused(terminalPanePasteHandlers),
      { scope: "app", when: "always", overFocused: true },
    );
    unregisterTerminalClipboardShortcuts = () => {
      stopC();
      stopV();
    };
  }

  const dispose = () => {
    stopFocusedNewTabBridge?.();
    stopFocusedNewTabBridge = null;
    setFocused(false);
    terminalPaneFindHandlers.delete(paneId);
    terminalPaneNewTabHandlers.delete(paneId);
    terminalPaneCopyHandlers.delete(paneId);
    terminalPanePasteHandlers.delete(paneId);
    if (lastFocusedTerminalPaneId === paneId) {
      lastFocusedTerminalPaneId = null;
    }
    if (terminalPaneFindHandlers.size === 0) {
      unbindTerminalCommandsKeymap?.();
      unbindTerminalCommandsKeymap = null;
      unregisterTerminalFindCommand?.();
      unregisterTerminalFindCommand = null;
      unregisterTerminalNewTabCommand?.();
      unregisterTerminalNewTabCommand = null;
    }
    if (terminalPaneCopyHandlers.size === 0) {
      unregisterTerminalClipboardShortcuts?.();
      unregisterTerminalClipboardShortcuts = null;
    }
  };

  return { paneId, setFocused, dispose };
}
