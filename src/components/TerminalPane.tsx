import {
  Clipboard,
  cleanup,
  colorScheme,
  computed,
  effect,
  keymap,
  openUrl,
  platform,
  reduceMotion,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { isAvailable as desktopAvailable, Menu as DesktopMenu } from "nsh/desktop";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type HostApi,
  type TerminalInfoDto,
  type TerminalProfileDto,
  type TerminalStreamEventDto,
} from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  Badge,
  Button,
  ContextMenu,
  Empty,
  Icon,
  IconButton,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  motionDuration,
  motionReducedDuration,
  Select,
  StatusPill,
  Terminal,
  type TerminalRef,
} from "../ui";
import { TerminalAccessoryBar } from "./TerminalAccessoryBar";
import {
  AI_CLI_TERMINAL_PRESETS,
  applyStickyModifiers,
  detectBracketedPasteMode,
  detectTerminalLinks,
  encodeTerminalPaste,
  extractFileDropPaths,
  findTerminalMatches,
  formatDroppedPaths,
  resolveShellKind,
  selectSurvivingTerminals,
  stepFindIndex,
  terminalFindShortcut,
  type TerminalFindMatch,
  type TerminalLink,
} from "./terminal_utils";

export interface TerminalPaneProps {
  /** Target host ID owning the **Daemon** / **Terminal worker**. */
  hostId: string;
  /** Working directory for launching new **Terminals**. */
  cwd: string;
  /** Optional owning **Workspace** ID. */
  workspaceId?: string;
  /** Optional existing **Terminal** ID to attach immediately on mount. */
  initialTerminalId?: string;
  /** Optional explicit **Terminal profile** ID preselected in the toolbar. */
  initialProfileId?: string;
  /** Optional startup command override when auto-creating a terminal. */
  autoCreateCommand?: string;
  /** Optional startup args override when auto-creating a terminal. */
  autoCreateArgs?: string[];
  /** Auto-create a terminal immediately if none is passed (defaults to `true`). */
  autoCreate?: boolean;
  /** Reattach surviving PTYs for `workspaceId` on mount/reconnect before creating (defaults to `true`). */
  reattachExisting?: boolean;
  /** Callback when a relative `path:line(:col)` link in terminal output is clicked. */
  onWorkspaceLinkJump?: (link: { path: string; line?: number; column?: number }) => void;
  /** Callback fired whenever a live terminal is created or attached (persists `terminalId` onto tabs). */
  onTerminalAttached?: (terminal: TerminalInfoDto) => void;
  /** Callback when user clicks Close on the pane (when standalone). */
  onClose?: () => void;
  /** Optional hook reporting resize intents sent (`"claim" | "update"`) for verification/telemetry. */
  onResizeDispatched?: (event: {
    terminalId: string;
    rows: number;
    cols: number;
    intent: "claim" | "update";
  }) => void;
  /** Optional hook observing decoded Rust-owned stream events (`replayBegin`, `replayComplete`, `output`, `exit`, `attention`). */
  onStreamEvent?: (event: TerminalStreamEventDto) => void;
  /** Optional hook reporting `clearInput()` calls after accessory bar dispatches. */
  onAccessoryClearInput?: () => void;
  /** Optional hook reporting copy shortcut / menu invocation for verification. */
  onCopyTriggered?: (event: { selectedText: string }) => void;
  /** Optional override for showing the mobile accessory bar (defaults to `!platform.desktop`). */
  forceMobileAccessory?: boolean;
  /** Optional split-pane callback invoked from the toolbar split action. */
  onSplitTerminal?: (direction: "right" | "down") => void;
  /** Callback fired when PTY emits an OSC window/tab title change (`>_ ...`). */
  onTitleChange?: (title: string) => void;
  /** Controls whether the top profile/controls toolbar renders (defaults to `true`; set `false` for Paseo clean canvas inside DockArea). */
  showToolbar?: boolean;
  /** Optional reduced-motion override for cursor blink & transitions in tests/previews. */
  reducedMotion?: boolean;
  /** Optional HostApi provider override for deterministic headless testing. */
  getApi?: () => HostApi | null;
  /** Whether to dispose the HostApi handle on cleanup (defaults to `true`). */
  disposeApi?: boolean;
  /** Stable test identifier for the pane container. */
  testID?: string;
}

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

function extractDroppedPaths(value: unknown): string[] {
  if (typeof value === "string") {
    const trimmed = value.trim();
    return trimmed ? [trimmed] : [];
  }
  if (Array.isArray(value)) {
    return value
      .filter((item): item is string => typeof item === "string" && item.trim().length > 0)
      .map((item) => item.trim());
  }
  if (value && typeof value === "object") {
    const obj = value as Record<string, unknown>;
    if (typeof obj.path === "string" && obj.path.trim()) {
      return [obj.path.trim()];
    }
    if (Array.isArray(obj.paths)) {
      return obj.paths
        .filter((item): item is string => typeof item === "string" && item.trim().length > 0)
        .map((item) => item.trim());
    }
  }
  return [];
}

/**
 * Interactive cross-platform **Terminal** pane composable as a `DockArea` **Tab**,
 * **Side pane**, or Mobile workspace surface.
 *
 * - Single-writer stream ownership in `lyrel-native` (`0x01`–`0x08` binary slots, chunked replay).
 * - Uses shared `src/ui/` `Terminal` wrapper (`sendComposing = false`, semantic token palette,
 *   `cursorBlink` gated on `!reduceMotion()`).
 * - Strict last-interacting-client-wins resize arbitration (`claim` on focus/interaction,
 *   `update` on passive resize).
 * - Sets `!terminal` focus context guard via `commandBus.setContextFlag("terminal", ...)`
 *   so global shortcuts never hijack `Ctrl+C`, `Ctrl+R`, `Tab`, or arrow keys.
 */
export function TerminalPane(props: TerminalPaneProps): JSX.Element {
  const paneId = `terminal-pane-${++nextTerminalPaneSeq}`;
  let termRef: TerminalRef | null = null;
  let hostApi: HostApi | null = null;
  let streamStop: (() => void) | null = null;
  let findEscapeStop: (() => void) | null = null;
  let findPrevStop: (() => void) | null = null;
  let disposed = false;
  let attachSeq = 0;
  let subscribedTerminalId: string | null = null;

  const profiles = signal<TerminalProfileDto[]>([]);
  const selectedProfileId = signal<string | null>(props.initialProfileId ?? null);
  const activeTerminal = signal<TerminalInfoDto | null>(null);
  const willResolveInitialTerminal = Boolean(
    props.initialTerminalId ||
      props.autoCreate !== false ||
      (props.reattachExisting !== false && props.workspaceId),
  );
  const resolvingInitialTerminal = signal(willResolveInitialTerminal);
  const terminalTabs = signal<TerminalInfoDto[]>([]);
  const status = signal<"idle" | "creating" | "connecting" | "replaying" | "ready" | "error">("idle");
  const errorMessage = signal<string | null>(null);
  const replayLines = signal<number>(0);
  const exitedInfo = signal<{ code: number | null } | null>(null);
  const attentionReason = signal<string | null>(null);
  const focused = signal(false);
  const sizeClaimed = signal(false);
  const ctrlActive = signal(false);
  const altActive = signal(false);
  const shiftActive = signal(false);
  const detectedLinks = signal<TerminalLink[]>([]);

  // Terminal find bar state.
  const findOpen = signal(false);
  const findQuery = signal("");
  const findMatches = signal<TerminalFindMatch[]>([]);
  const findActiveIndex = signal<number | null>(null);
  const terminalMountEpoch = signal(0);

  const MAX_RETAINED_OUTPUT_CHARS = 512 * 1024;
  let lastCols = 80;
  let lastRows = 24;
  let lastDispatchedCols = 0;
  let lastDispatchedRows = 0;
  let lastCopyShortcutAt = 0;
  let lastPasteShortcutAt = 0;
  let hasInitialTerminalLayout = false;
  let initialLayoutWaiters: Array<() => void> = [];
  let initialLayoutTimer: ReturnType<typeof setTimeout> | null = null;
  let hasEverClaimed = false;
  let hasWrittenOutput = false;
  let pendingRestoreFocus = false;
  let isSubscribed = false;
  let bracketedPaste = false;
  let selectedText = "";
  let pendingWriteChunks: string[] = [];
  let retainedOutputChunks: string[] = [];
  let retainedOutputChars = 0;
  let linkRefreshTimer: ReturnType<typeof setTimeout> | null = null;
  let runtimeEventStop: (() => void) | null = null;

  const getApi = (): HostApi | null => {
    if (hostApi) return hostApi;
    try {
      hostApi = props.getApi ? props.getApi() : HostRuntime.getApi(props.hostId);
      return hostApi;
    } catch (err) {
      errorMessage.set(String(err));
      status.set("error");
      return null;
    }
  };

  const activeShellKind = () => {
    const pid = selectedProfileId() ?? activeTerminal()?.profileId ?? null;
    const found = profiles().find((p) => p.id === pid);
    return resolveShellKind(found?.shell ?? pid, platform.os === "windows");
  };

  const setTerminalFocusGuard = (active: boolean) => {
    if (active) {
      focusedTerminalPanes.add(paneId);
      lastFocusedTerminalPaneId = paneId;
    } else {
      focusedTerminalPanes.delete(paneId);
    }
    focused.set(active);
    commandBus.setContextFlag("terminal", focusedTerminalPanes.size > 0);
  };

  const dismissFindBar = () => {
    findEscapeStop?.();
    findEscapeStop = null;
    findPrevStop?.();
    findPrevStop = null;
    findOpen.set(false);
    findQuery.set("");
    findMatches.set([]);
    findActiveIndex.set(null);
    setTerminalFocusGuard(true);
    termRef?.focus();
  };

  const toggleFindBar = () => {
    const next = !findOpen();
    if (!next) {
      dismissFindBar();
    } else {
      findOpen.set(true);
      setTerminalFocusGuard(false);
      findEscapeStop?.();
      findEscapeStop = keymap.bind(
        "escape",
        () => {
          if (findOpen()) dismissFindBar();
        },
        { when: "always", overFocused: true },
      );
    }
  };

  terminalPaneFindHandlers.set(paneId, toggleFindBar);
  if (!unregisterTerminalFindCommand) {
    unregisterTerminalFindCommand = commandBus.registerCommand({
      id: COMMAND_IDS.terminalFind,
      label: () => t("terminal.findToggle"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      shortcut: terminalFindShortcut(platform.os),
      when: "terminal && !overlay && !browser_guest",
      keyOptions: { when: "always", overFocused: true },
      run: () => {
        const focusedIds = Array.from(focusedTerminalPanes);
        const preferred =
          focusedIds[focusedIds.length - 1] ??
          (lastFocusedTerminalPaneId && terminalPaneFindHandlers.has(lastFocusedTerminalPaneId)
            ? lastFocusedTerminalPaneId
            : undefined);
        if (preferred) {
          terminalPaneFindHandlers.get(preferred)?.();
          return;
        }
        const allIds = Array.from(terminalPaneFindHandlers.keys());
        const fallback = allIds[allIds.length - 1];
        if (fallback) {
          terminalPaneFindHandlers.get(fallback)?.();
        }
      },
    });
    unbindTerminalCommandsKeymap = commandBus.bindKeymap();
  }

  const resetRetainedOutput = () => {
    retainedOutputChunks = [];
    retainedOutputChars = 0;
    hasWrittenOutput = false;
  };

  const recordRetainedOutput = (data: string) => {
    if (!data) return;
    hasWrittenOutput = true;
    retainedOutputChunks.push(data);
    retainedOutputChars += data.length;
    while (retainedOutputChars > MAX_RETAINED_OUTPUT_CHARS && retainedOutputChunks.length > 1) {
      const dropped = retainedOutputChunks.shift();
      if (dropped) retainedOutputChars -= dropped.length;
    }
  };

  const remountTerminalViewport = (restoreFocus: boolean) => {
    if (disposed || !showTerminalViewport()) return;
    if (restoreFocus) pendingRestoreFocus = true;
    pendingWriteChunks = [...retainedOutputChunks];
    termRef = null;
    terminalMountEpoch.update((n) => n + 1);
  };

  const writeToTerminal = (data: string) => {
    if (!data) return;
    recordRetainedOutput(data);
    if (termRef) {
      termRef.write(data);
      scheduleLinksAndFindRefresh();
    } else {
      pendingWriteChunks.push(data);
    }
  };

  const flushPendingWrites = () => {
    if (!termRef || pendingWriteChunks.length === 0) return;
    const chunks = pendingWriteChunks;
    pendingWriteChunks = [];
    for (const chunk of chunks) {
      termRef.write(chunk);
    }
    scheduleLinksAndFindRefresh();
  };

  const resolveInitialLayoutWaiters = () => {
    hasInitialTerminalLayout = true;
    if (initialLayoutTimer !== null) {
      clearTimeout(initialLayoutTimer);
      initialLayoutTimer = null;
    }
    if (initialLayoutWaiters.length === 0) return;
    const waiters = initialLayoutWaiters;
    initialLayoutWaiters = [];
    for (const resolve of waiters) resolve();
  };

  const waitForInitialTerminalLayout = (): Promise<void> => {
    if (hasInitialTerminalLayout || disposed) return Promise.resolve();
    return new Promise((resolve) => {
      initialLayoutWaiters.push(resolve);
      // Only use the short fallback timer in mock fixture tests (`props.getApi`) where a headless
      // layout pass may not run before attach; real runtime waits for non-zero `Terminal.onResize`
      // so hidden DockArea tabs never subscribe at stale default 24x80 dimensions.
      if (props.getApi && initialLayoutTimer === null) {
        initialLayoutTimer = setTimeout(() => {
          initialLayoutTimer = null;
          resolveInitialLayoutWaiters();
        }, 150);
      }
    });
  };

  const sendResize = (rows: number, cols: number, intent: "claim" | "update") => {
    const term = activeTerminal();
    const api = getApi();
    if (!term || !api || !isSubscribed) return;
    const safeRows = Math.max(1, Math.round(rows));
    const safeCols = Math.max(1, Math.round(cols));
    if (intent === "claim") {
      sizeClaimed.set(true);
      hasEverClaimed = true;
    }
    lastDispatchedRows = safeRows;
    lastDispatchedCols = safeCols;
    props.onResizeDispatched?.({
      terminalId: term.terminalId,
      rows: safeRows,
      cols: safeCols,
      intent,
    });
    void api
      .resizeTerminal(term.terminalId, safeRows, safeCols, intent)
      .catch((err) => {
        if (!disposed) errorMessage.set(String(err));
      });
  };

  const claimFocusAndSize = () => {
    setTerminalFocusGuard(true);
    const term = activeTerminal();
    if (!term) return;
    const api = getApi();
    if (api) {
      void api.focusTerminal(term.terminalId).then(
        () => {
          if (!disposed) attentionReason.set(null);
        },
        () => {
          // Focus clear is best-effort if terminal already exited.
        },
      );
    }
    sendResize(lastRows, lastCols, "claim");
    termRef?.focus();
  };

  const claimSizeOnInteraction = (focusTerminalView: boolean) => {
    const wasFocused = focused();
    setTerminalFocusGuard(true);
    if (isSubscribed && (!hasEverClaimed || !sizeClaimed())) {
      const term = activeTerminal();
      const api = getApi();
      if (term && api) {
        void api.focusTerminal(term.terminalId).then(
          () => {
            if (!disposed) attentionReason.set(null);
          },
          () => {
            // Focus clear is best-effort if terminal already exited.
          },
        );
      }
      sendResize(lastRows, lastCols, "claim");
    }
    if (focusTerminalView && !wasFocused) {
      termRef?.focus();
    }
  };

  const scheduleLinksAndFindRefresh = () => {
    if (linkRefreshTimer !== null) return;
    linkRefreshTimer = setTimeout(() => {
      linkRefreshTimer = null;
      if (disposed || !termRef) return;
      void termRef.text().then(
        (text) => {
          if (disposed) return;
          detectedLinks.set(detectTerminalLinks(text));
          if (findOpen() && findQuery().trim().length > 0) {
            const matches = findTerminalMatches(text, findQuery());
            findMatches.set(matches);
            findActiveIndex.set(matches.length > 0 ? 0 : null);
          }
        },
        () => {
          // Ignore transient read error during unmount.
        },
      );
    }, 60);
  };

  const sendInputBytes = (raw: string) => {
    const term = activeTerminal();
    const api = getApi();
    if (!term || !api || !isSubscribed || raw.length === 0) return;

    const payload = applyStickyModifiers(raw, {
      ctrl: ctrlActive(),
      alt: altActive(),
      shift: shiftActive(),
    });
    if (ctrlActive()) ctrlActive.set(false);
    if (altActive()) altActive.set(false);
    if (shiftActive()) shiftActive.set(false);

    if (!hasEverClaimed) {
      sendResize(lastRows, lastCols, "claim");
    }
    setTerminalFocusGuard(true);
    void api.sendTerminalInput(term.terminalId, payload).catch((err) => {
      if (!disposed) errorMessage.set(String(err));
    });
  };

  const handlePasteEscapedPaths = (paths: readonly string[]) => {
    const formatted = formatDroppedPaths(paths, activeShellKind());
    if (!formatted) return;
    sendInputBytes(encodeTerminalPaste(formatted, bracketedPaste));
  };

  const handleDrop = (evt: { value: unknown }) => {
    const paths = extractDroppedPaths(evt.value);
    if (paths.length > 0) {
      handlePasteEscapedPaths(paths);
      termRef?.focus();
    }
  };

  const handleFileDrop = (evt: {
    uris?: readonly string[];
    files?: readonly { name?: string }[];
  }) => {
    const paths = extractFileDropPaths(evt, platform.os === "windows");
    if (paths.length > 0) {
      handlePasteEscapedPaths(paths);
      termRef?.focus();
    }
  };

  const handleCopySelection = async () => {
    props.onCopyTriggered?.({ selectedText });
    if (selectedText) {
      try {
        await Clipboard.writeText(selectedText);
        return;
      } catch {
        // Fall through to native desktop edit role copy.
      }
    }
    if (desktopAvailable) {
      try {
        DesktopMenu.perform("copy");
        return;
      } catch {
        // Ignore if focused view has no native selection.
      }
    }
  };

  const handleClipboardPaste = async () => {
    try {
      const text = await Clipboard.readText();
      if (text) {
        sendInputBytes(encodeTerminalPaste(text, bracketedPaste));
        return;
      }
      const files = await Clipboard.readFiles().catch(() => [] as string[]);
      const paths = extractFileDropPaths({ uris: files }, platform.os === "windows");
      if (paths.length > 0) {
        handlePasteEscapedPaths(paths);
      }
    } catch (err) {
      errorMessage.set(String(err));
    }
  };

  const handlePastePathFromClipboard = async () => {
    try {
      const text = await Clipboard.readText();
      const trimmed = text.trim();
      if (!trimmed) {
        const files = await Clipboard.readFiles().catch(() => [] as string[]);
        const filePaths = extractFileDropPaths({ uris: files }, platform.os === "windows");
        if (filePaths.length > 0) {
          handlePasteEscapedPaths(filePaths);
        }
        return;
      }
      const lines = trimmed
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter((l) => l.length > 0);
      handlePasteEscapedPaths(lines);
    } catch (err) {
      errorMessage.set(String(err));
    }
  };

  const clearTerminalBuffer = () => {
    pendingWriteChunks = [];
    resetRetainedOutput();
    termRef?.reset();
    detectedLinks.set([]);
    findMatches.set([]);
    findActiveIndex.set(null);
  };

  const handleStreamEvent = (ev: TerminalStreamEventDto) => {
    if (disposed) return;
    props.onStreamEvent?.(ev);
    switch (ev.kind) {
      case "replayBegin":
        replayLines.set(ev.retainedHistoryLines ?? 0);
        status.set("replaying");
        bracketedPaste = false;
        pendingWriteChunks = [];
        resetRetainedOutput();
        termRef?.reset();
        break;
      case "replayComplete":
        status.set("ready");
        if (ev.data) {
          bracketedPaste = detectBracketedPasteMode(ev.data, bracketedPaste);
          writeToTerminal(ev.data);
        }
        if (
          hasInitialTerminalLayout &&
          ((typeof ev.rows === "number" && ev.rows !== lastRows) ||
            (typeof ev.cols === "number" && ev.cols !== lastCols))
        ) {
          sendResize(lastRows, lastCols, hasEverClaimed || focused() ? "claim" : "update");
        }
        break;
      case "restore":
        status.set("ready");
        bracketedPaste = false;
        pendingWriteChunks = [];
        resetRetainedOutput();
        termRef?.reset();
        if (ev.data) {
          bracketedPaste = detectBracketedPasteMode(ev.data, bracketedPaste);
          writeToTerminal(ev.data);
        }
        break;
      case "output":
        if (status() !== "ready") status.set("ready");
        if (ev.data) {
          bracketedPaste = detectBracketedPasteMode(ev.data, bracketedPaste);
          writeToTerminal(ev.data);
        }
        break;
      case "exit":
        exitedInfo.set({ code: ev.exitCode ?? null });
        break;
      case "attention":
        attentionReason.set(ev.reason ?? null);
        break;
      case "error":
        if (ev.error) {
          errorMessage.set(ev.error);
          status.set("error");
        }
        break;
      default:
        break;
    }
  };

  // Start single-writer stream subscription synchronously inside the reactive root
  // so NSH's reactive pump binds cleanly to this component owner.
  const mountApi = getApi();
  if (mountApi) {
    try {
      streamStop = mountApi.onTerminalEvent("*", (ev) => {
        const current = activeTerminal();
        if (current && ev.terminalId === current.terminalId) {
          handleStreamEvent(ev);
        }
      });
    } catch (err) {
      errorMessage.set(String(err));
      status.set("error");
    }
  }

  const attachTerminal = async (term: TerminalInfoDto, expectedSeq?: number) => {
    const api = getApi();
    if (!api || disposed) return;

    const seq = expectedSeq ?? ++attachSeq;
    const prevSubId = subscribedTerminalId;
    const sameTerminal =
      prevSubId === term.terminalId || activeTerminal()?.terminalId === term.terminalId;
    if (prevSubId && prevSubId !== term.terminalId) {
      subscribedTerminalId = null;
      void api.unsubscribeTerminal(prevSubId).catch(() => {});
    }

    isSubscribed = false;
    pendingWriteChunks = [];
    resetRetainedOutput();
    lastDispatchedCols = 0;
    lastDispatchedRows = 0;
    resolvingInitialTerminal.set(false);
    activeTerminal.set(term);
    exitedInfo.set(term.alive ? null : { code: term.exitCode ?? null });
    attentionReason.set(term.attentionReason ?? null);
    errorMessage.set(null);
    status.set("connecting");
    if (!sameTerminal) {
      hasEverClaimed = false;
      sizeClaimed.set(false);
    }
    detectedLinks.set([]);

    try {
      await waitForInitialTerminalLayout();
      if (disposed || seq !== attachSeq) return;
      const sub = await api.subscribeTerminal(term.terminalId, 2000);
      if (disposed || seq !== attachSeq) {
        if (sub.terminal.terminalId !== subscribedTerminalId) {
          void api.unsubscribeTerminal(sub.terminal.terminalId).catch(() => {});
        }
        return;
      }
      isSubscribed = true;
      subscribedTerminalId = sub.terminal.terminalId;
      activeTerminal.set(sub.terminal);
      terminalTabs.update((prev) => {
        const exists = prev.some((item) => item.terminalId === sub.terminal.terminalId);
        return exists
          ? prev.map((item) => (item.terminalId === sub.terminal.terminalId ? sub.terminal : item))
          : [...prev, sub.terminal];
      });
      props.onTerminalAttached?.(sub.terminal);
      if (status() === "connecting") {
        status.set("ready");
      }
      // Preserve `claim` if this pane already claimed ownership or holds focus; passive attach sends `update`.
      sendResize(lastRows, lastCols, hasEverClaimed || focused() ? "claim" : "update");
    } catch (err) {
      if (seq === attachSeq) {
        isSubscribed = false;
        if (!disposed) {
          errorMessage.set(String(err));
          status.set("error");
        }
      }
    }
  };

  const createAndAttachTerminal = async (
    profileIdOverride?: string | null,
    launchOverride?: { command?: string; args?: string[] },
  ) => {
    const api = getApi();
    if (!api || disposed) {
      resolvingInitialTerminal.set(false);
      return;
    }
    const seq = ++attachSeq;
    resolvingInitialTerminal.set(false);
    status.set("creating");
    errorMessage.set(null);
    try {
      await waitForInitialTerminalLayout();
      if (disposed || seq !== attachSeq) return;
      const term = await api.createTerminal({
        cwd: props.cwd,
        workspaceId: props.workspaceId,
        profileId: profileIdOverride ?? selectedProfileId() ?? undefined,
        command: launchOverride?.command ?? props.autoCreateCommand,
        args: launchOverride?.args ?? props.autoCreateArgs,
        rows: lastRows,
        cols: lastCols,
      });
      if (disposed || seq !== attachSeq) return;
      await attachTerminal(term, seq);
    } catch (err) {
      if (!disposed && seq === attachSeq) {
        errorMessage.set(String(err));
        status.set("error");
      }
    }
  };

  const killActiveTerminal = async () => {
    const term = activeTerminal();
    const api = getApi();
    if (!term || !api) return;
    attachSeq += 1;
    try {
      await api.killTerminal(term.terminalId);
      isSubscribed = false;
      subscribedTerminalId = null;
      pendingWriteChunks = [];
      const remaining = terminalTabs().filter((item) => item.terminalId !== term.terminalId);
      terminalTabs.set(remaining);
      activeTerminal.set(null);
      exitedInfo.set(null);
      attentionReason.set(null);
      sizeClaimed.set(false);
      hasEverClaimed = false;
      status.set("idle");
      termRef?.reset();
      detectedLinks.set([]);
      if (props.showToolbar === false && (props.initialTerminalId || remaining.length === 0)) {
        props.onClose?.();
      } else if (remaining.length > 0) {
        await attachTerminal(remaining[remaining.length - 1]);
      }
    } catch (err) {
      if (!disposed) errorMessage.set(String(err));
    }
  };

  const runFind = (query: string) => {
    findQuery.set(query);
    if (!termRef || !query.trim()) {
      findMatches.set([]);
      findActiveIndex.set(null);
      return;
    }
    void termRef.text().then(
      (text) => {
        if (disposed) return;
        const matches = findTerminalMatches(text, query);
        findMatches.set(matches);
        findActiveIndex.set(matches.length > 0 ? 0 : null);
      },
      () => {
        findMatches.set([]);
        findActiveIndex.set(null);
      },
    );
  };

  const stepFind = (delta: 1 | -1) => {
    findActiveIndex.set(stepFindIndex(findActiveIndex(), findMatches().length, delta));
  };

  const handleOpenLink = (link: TerminalLink) => {
    if (link.kind === "url") {
      void openUrl(link.url).catch((err: unknown) => {
        if (!disposed) errorMessage.set(String(err));
      });
    } else {
      props.onWorkspaceLinkJump?.({
        path: link.path,
        line: link.line,
        column: link.column,
      });
    }
  };

  const recoverWorkspaceTerminals = async (api: HostApi): Promise<boolean> => {
    if (disposed) return false;
    try {
      const list = await api.listTerminals(null, props.workspaceId ?? null);
      if (disposed) return false;
      const preferredId = activeTerminal()?.terminalId ?? props.initialTerminalId ?? null;
      const { tabs, active } = selectSurvivingTerminals(list, preferredId);
      if (tabs.length > 0 && active) {
        terminalTabs.set(tabs);
        if (isSubscribed && subscribedTerminalId === active.terminalId) {
          resolvingInitialTerminal.set(false);
          activeTerminal.set(active);
          return true;
        }
        await attachTerminal(active);
        return true;
      }
      return false;
    } catch (err) {
      if (!disposed) errorMessage.set(String(err));
      return false;
    }
  };

  // Load Terminal profiles and attach/auto-create on mount.
  // Deferred via queueMicrotask so any getApi()/status signal updates never happen synchronously inside effect().
  let initialized = false;
  effect(() => {
    if (initialized) return;
    initialized = true;
    queueMicrotask(() => {
      if (disposed) return;
      const api = getApi();
      if (!api) {
        resolvingInitialTerminal.set(false);
        return;
      }

      void (async () => {
      // Guarantee the HostRuntime reactive pump is started on this engine thread
      // (safe even when TerminalPane is mounted standalone without AppShell).
      try {
        await HostRuntime.hosts();
      } catch {
        // Non-fatal if already initialized.
      }
      if (!props.getApi && !runtimeEventStop) {
        try {
          const stop = await HostRuntime.onEvent((event) => {
            if (disposed || event.hostId !== props.hostId) return;
            if (event.kind === "connected" || event.kind === "subscriptionsRestored") {
              const currentApi = getApi();
              if (currentApi) {
                void recoverWorkspaceTerminals(currentApi);
              }
            }
          });
          if (disposed) {
            stop();
          } else {
            runtimeEventStop = stop;
          }
        } catch {
          // Non-fatal in standalone/offline fixtures.
        }
      }
      try {
        const list = await api.listTerminalProfiles();
        if (!disposed) {
          profiles.set(list);
          // Only pre-select a profile when explicitly requested via `initialProfileId`;
          // otherwise let default terminals launch the daemon's OS default shell (`COMSPEC`/`$SHELL`)
          // and prevent shell profile args (e.g. PowerShell `-NoLogo`) from leaking onto `autoCreateCommand`.
          if (props.initialProfileId && list.some((p) => p.id === props.initialProfileId)) {
            selectedProfileId.set(props.initialProfileId);
          }
        }
      } catch {
        // Profile listing failure is non-fatal when launching with daemon default shell.
      }

      if (disposed) return;

      if (props.initialTerminalId) {
        try {
          const scoped = await api.listTerminals(null, props.workspaceId ?? null);
          let match = scoped.find((item) => item.terminalId === props.initialTerminalId);
          if (!match && props.workspaceId) {
            const all = await api.listTerminals(null, null);
            match = all.find((item) => item.terminalId === props.initialTerminalId);
          }
          if (match) {
            const { tabs } = selectSurvivingTerminals(scoped, match.terminalId);
            if (tabs.length > 0) terminalTabs.set(tabs);
            await attachTerminal(match);
            return;
          }
          if (!disposed) {
            resolvingInitialTerminal.set(false);
            status.set("error");
            errorMessage.set(`Terminal ${props.initialTerminalId} is no longer running.`);
          }
          return;
        } catch (err) {
          if (!disposed) {
            resolvingInitialTerminal.set(false);
            errorMessage.set(String(err));
          }
          return;
        }
      }

      if (props.reattachExisting !== false && props.workspaceId) {
        const recovered = await recoverWorkspaceTerminals(api);
        if (recovered || disposed) return;
      }

      if (props.autoCreate !== false) {
        await createAndAttachTerminal();
        return;
      }
      if (!disposed) {
        resolvingInitialTerminal.set(false);
      }
      })();
    });
  });

  // Route `terminalNewTab` (`mod+j` on Windows/Linux, `ctrl+shift+`` on macOS) through `commandBus`.
  // When AppShell is mounted it already owns `COMMAND_IDS.terminalNewTab`; register only as standalone fallback.
  terminalPaneNewTabHandlers.set(paneId, () => {
    void createAndAttachTerminal(selectedProfileId());
  });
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
      run: () => {
        const focusedIds = Array.from(focusedTerminalPanes);
        const preferred =
          focusedIds[focusedIds.length - 1] ??
          (lastFocusedTerminalPaneId && terminalPaneNewTabHandlers.has(lastFocusedTerminalPaneId)
            ? lastFocusedTerminalPaneId
            : undefined);
        if (preferred) {
          terminalPaneNewTabHandlers.get(preferred)?.();
          return;
        }
        const allIds = Array.from(terminalPaneNewTabHandlers.keys());
        const fallback = allIds[allIds.length - 1];
        if (fallback) {
          terminalPaneNewTabHandlers.get(fallback)?.();
        }
      },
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
          if (disposed || !focused() || findOpen()) return;
          void commandBus.execute(COMMAND_IDS.terminalNewTab, "shortcut");
        },
        { when: "always", overFocused: true },
      );
    }
  }

  const triggerCopyFromShortcut = () => {
    if (disposed || !focused() || findOpen() || commandBus.context().overlay) return;
    const now = Date.now();
    if (now - lastCopyShortcutAt < 50) return;
    lastCopyShortcutAt = now;
    void handleCopySelection();
  };

  const triggerPasteFromShortcut = () => {
    if (disposed || !focused() || findOpen() || commandBus.context().overlay) return;
    const now = Date.now();
    if (now - lastPasteShortcutAt < 50) return;
    lastPasteShortcutAt = now;
    void handleClipboardPaste();
  };

  terminalPaneCopyHandlers.set(paneId, triggerCopyFromShortcut);
  terminalPanePasteHandlers.set(paneId, triggerPasteFromShortcut);
  if (!unregisterTerminalClipboardShortcuts) {
    const dispatchFocused = (handlers: Map<string, () => void>) => {
      if (focusedTerminalPanes.size === 0 || commandBus.context().overlay) return;
      const focusedIds = Array.from(focusedTerminalPanes);
      const preferred = focusedIds[focusedIds.length - 1];
      if (preferred) {
        handlers.get(preferred)?.();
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

  let lastObservedColorScheme = colorScheme();
  effect(() => {
    const scheme = colorScheme();
    if (scheme === lastObservedColorScheme) return;
    lastObservedColorScheme = scheme;
    queueMicrotask(() => {
      if (!disposed && hasWrittenOutput && showTerminalViewport()) {
        remountTerminalViewport(focused());
      }
    });
  });

  cleanup(() => {
    disposed = true;
    attachSeq += 1;
    isSubscribed = false;
    pendingWriteChunks = [];
    stopFocusedNewTabBridge?.();
    stopFocusedNewTabBridge = null;
    runtimeEventStop?.();
    runtimeEventStop = null;
    findEscapeStop?.();
    findEscapeStop = null;
    findPrevStop?.();
    findPrevStop = null;
    setTerminalFocusGuard(false);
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
    resolveInitialLayoutWaiters();
    if (linkRefreshTimer !== null) {
      clearTimeout(linkRefreshTimer);
      linkRefreshTimer = null;
    }
    const termId = subscribedTerminalId ?? activeTerminal()?.terminalId ?? null;
    subscribedTerminalId = null;
    if (streamStop) {
      streamStop();
      streamStop = null;
    }
    const apiToCleanup = hostApi;
    hostApi = null;
    if (apiToCleanup) {
      const safeDispose = () => {
        if (props.disposeApi === false) return;
        try {
          apiToCleanup.dispose();
        } catch {
          // Ignore if already disposed during host removal.
        }
      };
      if (termId) {
        void Promise.resolve()
          .then(() => apiToCleanup.unsubscribeTerminal(termId))
          .catch(() => {})
          .finally(safeDispose);
      } else {
        safeDispose();
      }
    }
  });

  const profileItems = () =>
    profiles().map((p) => ({
      value: p.id,
      title: p.label,
    }));

  const findCountLabel = () => {
    const total = findMatches().length;
    const idx = findActiveIndex();
    if (total <= 0 || idx === null) return t("terminal.findEmpty");
    return t("terminal.findCount", { current: idx + 1, total });
  };

  const isReducedMotion = () => Boolean(props.reducedMotion ?? reduceMotion());

  const findBarStyle = () => ({
    transitionDuration: isReducedMotion() ? motionReducedDuration.fast : motionDuration.fast,
  });

  const isDesktop = () => platform.desktop;

  const showTerminalViewport = computed(
    () =>
      Boolean(activeTerminal()) ||
      resolvingInitialTerminal() ||
      status() === "creating" ||
      status() === "connecting",
  );

  return (
    <View
      testID={props.testID ?? "terminal-pane"}
      canDrop={() => true}
      onDrop={handleDrop}
      onFileDrop={handleFileDrop}
      class="min-h-0 flex-1 bg-background text-foreground"
    >
      {/* Compact DockArea-friendly header/toolbar; hidden only when `showToolbar === false` */}
      {() =>
        props.showToolbar === false ? null : (
      <View
        testID="terminal-toolbar"
        class="flex-row flex-wrap items-center justify-between gap-1.5 border-b border-border bg-card px-2 py-1"
      >
        <View class="flex-row flex-wrap items-center gap-1.5">
          <Icon name="terminal" size="sm" tone="muted-foreground" />
          <Select
            testID="terminal-profile-select"
            size={isDesktop() ? "sm" : "md"}
            items={profileItems()}
            value={selectedProfileId()}
            placeholder={t("terminal.profileLabel")}
            accessibilityLabel={t("terminal.profileLabel")}
            class="min-w-28"
            onChange={({ value }) => {
              selectedProfileId.set(value);
            }}
          />
          <Button
            testID="terminal-create-btn"
            variant="outline"
            size={isDesktop() ? "sm" : "md"}
            loading={status() === "creating"}
            onPress={() => void createAndAttachTerminal(selectedProfileId())}
          >
            {t("terminal.createAction")}
          </Button>
          <Menu
            testID="terminal-ai-presets-menu"
            placement="bottom"
            align="start"
            reducedMotion={isReducedMotion()}
            trigger={
              <View
                testID="terminal-ai-presets-trigger"
                role="button"
                accessibilityLabel={t("workspace.tabs.actions.terminalProfilesMenu")}
                class="h-8 flex-row items-center gap-1 rounded-md border border-border-accent bg-surface-1 px-2 hover:bg-muted/60 active:opacity-80"
              >
                <Icon name="sparkles" size="xs" tone="primary" />
                <Icon name="chevron-down" size="xs" tone="muted-foreground" />
              </View>
            }
          >
            {AI_CLI_TERMINAL_PRESETS.map((preset) => (
              <MenuItem
                testID={`terminal-ai-preset-${preset.id}`}
                icon="bot"
                reducedMotion={isReducedMotion()}
                onSelect={() =>
                  void createAndAttachTerminal(selectedProfileId(), {
                    command: preset.command,
                  })
                }
              >
                {preset.label}
              </MenuItem>
            ))}
          </Menu>
          {props.onSplitTerminal ? (
            <IconButton
              testID="terminal-split-btn"
              icon="columns-2"
              size={isDesktop() ? "sm" : "md"}
              variant="ghost"
              accessibilityLabel={t("workspace.tabs.actions.splitRight")}
              onPress={() => props.onSplitTerminal?.("right")}
            />
          ) : null}
          {() =>
            activeTerminal() ? (
              <Button
                testID="terminal-claim-size-btn"
                variant={sizeClaimed() ? "secondary" : "ghost"}
                size={isDesktop() ? "sm" : "md"}
                onPress={() => claimFocusAndSize()}
              >
                {sizeClaimed() ? t("terminal.ownerClaimed") : t("terminal.focusAction")}
              </Button>
            ) : null
          }
        </View>

        <View class="flex-row flex-wrap items-center gap-1.5">
          {() =>
            activeTerminal() ? (
              <Badge
                testID="terminal-size-owner-badge"
                variant={sizeClaimed() ? "info" : "outline"}
                size="sm"
              >
                {sizeClaimed() ? t("terminal.ownerClaimed") : t("terminal.ownerPassive")}
              </Badge>
            ) : null
          }
          <Badge
            testID="terminal-guard-badge"
            variant={focused() ? "success" : "outline"}
            size="sm"
          >
            {focused() ? t("terminal.guardActive") : t("terminal.guardInactive")}
          </Badge>
          {() => {
            const reason = attentionReason();
            if (!reason) return null;
            return (
              <StatusPill
                testID="terminal-attention-pill"
                size="sm"
                dot
                tone={reason === "needs_input" ? "warning" : "info"}
              >
                {reason === "needs_input"
                  ? t("terminal.attentionNeedsInput")
                  : t("terminal.attentionFinished")}
              </StatusPill>
            );
          }}
          {() => {
            const exited = exitedInfo();
            if (!exited) return null;
            return (
              <Badge testID="terminal-exit-badge" variant="secondary" size="sm">
                {exited.code !== null
                  ? t("terminal.exitedBadge", { code: exited.code })
                  : t("terminal.exitedNoCode")}
              </Badge>
            );
          }}
          <IconButton
            testID="terminal-paste-path-btn"
            icon="copy"
            size={isDesktop() ? "sm" : "md"}
            variant="ghost"
            disabled={!activeTerminal()}
            accessibilityLabel={t("terminal.pastePathHint")}
            onPress={() => void handlePastePathFromClipboard()}
          />
          <IconButton
            testID="terminal-find-toggle-btn"
            icon="search"
            size={isDesktop() ? "sm" : "md"}
            variant="ghost"
            selected={findOpen()}
            accessibilityLabel={t("terminal.findToggle")}
            onPress={toggleFindBar}
          />
          <Menu
            testID="terminal-actions-menu"
            align="end"
            reducedMotion={isReducedMotion()}
            trigger={
              <View
                testID="terminal-actions-menu-btn"
                role="button"
                focusable
                accessibilityLabel={t("workspaceHeader.moreActions")}
                class="size-7 items-center justify-center rounded-md hover:bg-surface-hover"
              >
                <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
              </View>
            }
          >
            <MenuItem
              testID="terminal-toolbar-copy"
              icon="copy"
              reducedMotion={isReducedMotion()}
              disabled={!activeTerminal()}
              onSelect={() => void handleCopySelection()}
            >
              {t("terminal.accessory.copy")}
            </MenuItem>
            <MenuItem
              testID="terminal-toolbar-paste"
              icon="clipboard-paste"
              reducedMotion={isReducedMotion()}
              disabled={!activeTerminal()}
              onSelect={() => void handleClipboardPaste()}
            >
              {t("terminal.accessory.paste")}
            </MenuItem>
            <MenuItem
              testID="terminal-toolbar-paste-path"
              icon="file"
              reducedMotion={isReducedMotion()}
              disabled={!activeTerminal()}
              onSelect={() => void handlePastePathFromClipboard()}
            >
              {t("terminal.pastePathHint")}
            </MenuItem>
            <MenuSeparator />
            <MenuItem
              testID="terminal-toolbar-clear"
              icon="rotate-ccw"
              reducedMotion={isReducedMotion()}
              disabled={!activeTerminal()}
              onSelect={clearTerminalBuffer}
            >
              {t("terminal.clearBuffer")}
            </MenuItem>
            <MenuItem
              testID="terminal-toolbar-find"
              icon="search"
              reducedMotion={isReducedMotion()}
              onSelect={() => void commandBus.execute(COMMAND_IDS.terminalFind, "menu")}
            >
              {t("terminal.findToggle")}
            </MenuItem>
            {props.onSplitTerminal ? <MenuSeparator /> : null}
            {props.onSplitTerminal ? (
              <MenuItem
                testID="terminal-toolbar-split-right"
                icon="columns-2"
                reducedMotion={isReducedMotion()}
                onSelect={() => props.onSplitTerminal?.("right")}
              >
                {t("terminal.splitVertical")}
              </MenuItem>
            ) : null}
            {props.onSplitTerminal ? (
              <MenuItem
                testID="terminal-toolbar-split-down"
                icon="rows-2"
                reducedMotion={isReducedMotion()}
                onSelect={() => props.onSplitTerminal?.("down")}
              >
                {t("terminal.splitHorizontal")}
              </MenuItem>
            ) : null}
            <MenuSeparator />
            <MenuItem
              testID="terminal-toolbar-kill"
              icon="trash"
              destructive
              reducedMotion={isReducedMotion()}
              disabled={!activeTerminal()}
              onSelect={() => void killActiveTerminal()}
            >
              {t("terminal.killAction")}
            </MenuItem>
          </Menu>
          {() =>
            activeTerminal() ? (
              <IconButton
                testID="terminal-kill-btn"
                icon="trash"
                size={isDesktop() ? "sm" : "md"}
                variant="ghost"
                accessibilityLabel={t("terminal.killAction")}
                onPress={() => void killActiveTerminal()}
              />
            ) : null
          }
          {props.onClose ? (
            <IconButton
              testID="terminal-close-pane-btn"
              icon="x"
              size={isDesktop() ? "sm" : "md"}
              variant="ghost"
              accessibilityLabel={t("terminal.closePaneAction")}
              onPress={() => props.onClose?.()}
            />
          ) : null}
        </View>
      </View>
        )
      }

      {/* Recoverable error banner */}
      {() => {
        const err = errorMessage();
        if (!err) return null;
        return (
          <View
            testID="terminal-error-banner"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-muted px-3 py-1.5"
          >
            <Text class="min-w-0 flex-1 text-xs text-destructive">
              {t("terminal.errorPrefix", { error: err })}
            </Text>
            <IconButton
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("ui.dismiss")}
              onPress={() => errorMessage.set(null)}
            />
          </View>
        );
      }}

      {/* Transient connecting / replay banner */}
      {() => {
        const st = status();
        if (st !== "connecting" && st !== "replaying") return null;
        return (
          <View
            testID="terminal-replay-banner"
            class="border-b border-border bg-muted px-3 py-1"
          >
            <Text class="text-xs text-muted-foreground">
              {st === "replaying"
                ? t("terminal.replaying", { lines: replayLines() })
                : t("terminal.connecting")}
            </Text>
          </View>
        );
      }}

      {/* Multi-terminal tab switcher strip when multiple in-pane sessions exist (hidden in Paseo clean canvas or DockArea per-terminal tabs) */}
      {() => {
        if (props.showToolbar === false || props.initialTerminalId) return null;
        const tabs = terminalTabs();
        if (tabs.length <= 1) return null;
        const activeId = activeTerminal()?.terminalId ?? null;
        return (
          <View
            testID="terminal-tabs-strip"
            class="flex-row flex-wrap items-center gap-1 border-b border-border bg-surface-1 px-2.5 py-1"
          >
            {tabs.map((item, idx) => {
              const selected = item.terminalId === activeId;
              return (
                <Button
                  testID={`terminal-tab-${item.terminalId}`}
                  variant={selected ? "secondary" : "ghost"}
                  size="sm"
                  onPress={() => {
                    if (!selected) {
                      void attachTerminal(item);
                    }
                  }}
                >
                  {item.title?.trim() || `${t("workspace.tabs.fallback.terminal")} ${idx + 1}`}
                </Button>
              );
            })}
          </View>
        );
      }}

      {/* Main Terminal Viewport with Right-Click Context Menu */}
      <ContextMenu
        testID="terminal-context-menu"
        class="min-h-0 flex-1"
        reducedMotion={isReducedMotion()}
        trigger={
          <View
            testID="terminal-viewport-wrapper"
            selectable
            captureKeys={["ctrl+shift+c", "ctrl+shift+v"]}
            onFocusIn={() => {
              if (!findOpen()) claimSizeOnInteraction(false);
            }}
            onFocusOut={() => setTerminalFocusGuard(false)}
            onPressDown={() => {
              if (!findOpen()) claimSizeOnInteraction(true);
            }}
            onKeyDown={(e) => {
              if (disposed || !focused() || findOpen() || commandBus.context().overlay) return;
              const m = e.modifiers;
              if (!m.control || !m.shift || m.alt || m.platform) return;
              const k = e.key.toLowerCase();
              if (k === "c" || e.code === "KeyC") {
                setTerminalFocusGuard(true);
                triggerCopyFromShortcut();
              } else if (k === "v" || e.code === "KeyV") {
                setTerminalFocusGuard(true);
                triggerPasteFromShortcut();
              }
            }}
            onSelectionChange={({ text }) => {
              selectedText = text;
            }}
            class="relative min-h-0 flex-1 bg-background p-2"
          >
            {() => {
              if (!showTerminalViewport()) {
                return (
                  <View class="flex-1 items-center justify-center">
                    <Empty
                      icon="terminal"
                      title={t("terminal.emptyTitle")}
                      description={t("terminal.emptyDesc")}
                      action={
                        <Button
                          testID="terminal-empty-create-btn"
                          variant="primary"
                          size={isDesktop() ? "sm" : "md"}
                          onPress={() => void createAndAttachTerminal(selectedProfileId())}
                        >
                          {t("terminal.createAction")}
                        </Button>
                      }
                    />
                  </View>
                );
              }
              const epoch = terminalMountEpoch();
              const renderTerminalElement = () => (
                <Terminal
                  ref={(ref) => {
                    termRef = ref;
                    if (ref) {
                      flushPendingWrites();
                      if (pendingRestoreFocus) {
                        pendingRestoreFocus = false;
                        setTerminalFocusGuard(true);
                        ref.focus();
                      }
                    }
                  }}
                  testID="terminal-view"
                  class="min-h-0 flex-1"
                  scrollback={10_000}
                  cursorBlink={!isReducedMotion()}
                  accessibilityLabel={t("terminal.accessibilityLabel")}
                  onFocusIn={() => claimSizeOnInteraction(false)}
                  onData={({ data }) => sendInputBytes(data)}
                  onResize={({ cols, rows }) => {
                    if (cols <= 0 || rows <= 0) return;
                    const nextCols = Math.max(1, cols);
                    const nextRows = Math.max(1, rows);
                    lastCols = nextCols;
                    lastRows = nextRows;
                    if (!hasInitialTerminalLayout) {
                      resolveInitialLayoutWaiters();
                    }
                    if (nextCols !== lastDispatchedCols || nextRows !== lastDispatchedRows) {
                      sendResize(
                        lastRows,
                        lastCols,
                        hasEverClaimed || focused() ? "claim" : "update",
                      );
                    }
                  }}
                  onTitleChange={({ title }) => {
                    const clean = title.trim();
                    if (!clean) return;
                    const current = activeTerminal();
                    if (current && clean !== current.title) {
                      activeTerminal.set({ ...current, title: clean });
                    }
                    props.onTitleChange?.(clean);
                  }}
                />
              );
              return epoch % 2 === 0 ? (
                renderTerminalElement()
              ) : (
                <View class="min-h-0 flex-1">{renderTerminalElement()}</View>
              );
            }}

            {/* Floating Terminal Find Bar (top-right overlay inside terminal-viewport-wrapper) */}
            {() =>
              findOpen() ? (
                <View
                  testID="terminal-find-bar"
                  class="absolute right-3 top-2 z-20 w-[340px] max-w-[90%] flex-row items-center gap-1.5 rounded-lg border border-border-accent bg-surface-1 p-1.5 shadow-sm"
                  style={findBarStyle()}
                >
                  <Icon name="search" size="xs" tone="muted-foreground" />
                  <Input
                    testID="terminal-find-input"
                    size="sm"
                    autoFocus
                    value={findQuery()}
                    placeholder={t("terminal.findPlaceholder")}
                    accessibilityLabel={t("terminal.findToggle")}
                    class="min-w-0 flex-1"
                    onChange={({ value }) => runFind(value)}
                    onSubmit={() => stepFind(1)}
                    onFocus={() => {
                      findPrevStop?.();
                      findPrevStop = keymap.bind(
                        "shift+enter",
                        () => {
                          if (findOpen()) stepFind(-1);
                        },
                        { forFocus: true },
                      );
                    }}
                    onBlur={() => {
                      findPrevStop?.();
                      findPrevStop = null;
                    }}
                  />
                  <Text
                    testID="terminal-find-count"
                    class="min-w-10 shrink-0 text-center text-xs text-muted-foreground tabular-nums"
                  >
                    {findCountLabel()}
                  </Text>
                  <IconButton
                    testID="terminal-find-prev"
                    icon="chevron-up"
                    size="sm"
                    variant="ghost"
                    disabled={findMatches().length <= 0}
                    accessibilityLabel={t("terminal.findPrev")}
                    onPress={() => stepFind(-1)}
                  />
                  <IconButton
                    testID="terminal-find-next"
                    icon="chevron-down"
                    size="sm"
                    variant="ghost"
                    disabled={findMatches().length <= 0}
                    accessibilityLabel={t("terminal.findNext")}
                    onPress={() => stepFind(1)}
                  />
                  <IconButton
                    testID="terminal-find-close"
                    icon="x"
                    size="sm"
                    variant="ghost"
                    accessibilityLabel={t("terminal.findClose")}
                    onPress={dismissFindBar}
                  />
                </View>
              ) : null
            }
          </View>
        }
      >
        <MenuItem
          testID="terminal-ctx-copy"
          icon="copy"
          reducedMotion={isReducedMotion()}
          disabled={!activeTerminal()}
          onSelect={() => void handleCopySelection()}
        >
          {t("terminal.accessory.copy")}
        </MenuItem>
        <MenuItem
          testID="terminal-ctx-paste"
          icon="clipboard-paste"
          reducedMotion={isReducedMotion()}
          disabled={!activeTerminal()}
          onSelect={() => void handleClipboardPaste()}
        >
          {t("terminal.accessory.paste")}
        </MenuItem>
        <MenuItem
          testID="terminal-ctx-paste-path"
          icon="file"
          reducedMotion={isReducedMotion()}
          disabled={!activeTerminal()}
          onSelect={() => void handlePastePathFromClipboard()}
        >
          {t("terminal.pastePathHint")}
        </MenuItem>
        <MenuSeparator />
        <MenuItem
          testID="terminal-ctx-clear"
          icon="rotate-ccw"
          reducedMotion={isReducedMotion()}
          disabled={!activeTerminal()}
          onSelect={clearTerminalBuffer}
        >
          {t("terminal.clearBuffer")}
        </MenuItem>
        <MenuItem
          testID="terminal-ctx-find"
          icon="search"
          reducedMotion={isReducedMotion()}
          onSelect={() => void commandBus.execute(COMMAND_IDS.terminalFind, "contextMenu")}
        >
          {t("terminal.findToggle")}
        </MenuItem>
        {props.onSplitTerminal ? <MenuSeparator /> : null}
        {props.onSplitTerminal ? (
          <MenuItem
            testID="terminal-ctx-split-right"
            icon="columns-2"
            reducedMotion={isReducedMotion()}
            onSelect={() => props.onSplitTerminal?.("right")}
          >
            {t("terminal.splitVertical")}
          </MenuItem>
        ) : null}
        {props.onSplitTerminal ? (
          <MenuItem
            testID="terminal-ctx-split-down"
            icon="rows-2"
            reducedMotion={isReducedMotion()}
            onSelect={() => props.onSplitTerminal?.("down")}
          >
            {t("terminal.splitHorizontal")}
          </MenuItem>
        ) : null}
        <MenuSeparator />
        <MenuItem
          testID="terminal-ctx-kill"
          icon="trash"
          destructive
          reducedMotion={isReducedMotion()}
          disabled={!activeTerminal()}
          onSelect={() => void killActiveTerminal()}
        >
          {t("terminal.killAction")}
        </MenuItem>
      </ContextMenu>

      {/* Detected clickable URLs & relative paths (`path:line(:col)`) */}
      {() => {
        const links = detectedLinks();
        if (links.length === 0) return null;
        return (
          <View
            testID="terminal-links-bar"
            accessibilityLabel={t("terminal.linksLabel")}
            class="flex-row flex-wrap items-center gap-1.5 border-t border-border bg-card px-2.5 py-1"
          >
            {links.slice(0, 6).map((link, idx) => (
              <Button
                testID={`terminal-link-${idx}`}
                variant="ghost"
                size="sm"
                accessibilityLabel={
                  link.kind === "url"
                    ? t("terminal.linkOpenUrl", { url: link.url })
                    : t("terminal.linkOpenPath", { target: link.raw })
                }
                onPress={() => handleOpenLink(link)}
              >
                <View class="flex-row items-center gap-1">
                  <Icon
                    name={link.kind === "url" ? "external-link" : "file"}
                    size="sm"
                    tone="info"
                  />
                  <Text class="font-mono text-xs text-info underline">{link.raw}</Text>
                </View>
              </Button>
            ))}
          </View>
        );
      }}

      {/* Mobile accessory key bar (iOS InputAccessoryView; Android / Mobile Web bottom-docked bar) */}
      <TerminalAccessoryBar
        visible={props.forceMobileAccessory}
        ctrlActive={ctrlActive()}
        altActive={altActive()}
        shiftActive={shiftActive()}
        disabled={!activeTerminal()}
        onSendBytes={(bytes) => sendInputBytes(bytes)}
        onToggleCtrl={() => ctrlActive.update((prev) => !prev)}
        onToggleAlt={() => altActive.update((prev) => !prev)}
        onToggleShift={() => shiftActive.update((prev) => !prev)}
        onPaste={() => void handleClipboardPaste()}
        onCopySelection={() => {
          if (!termRef) return;
          void termRef.text().then((text) => {
            if (text) void Clipboard.writeText(text);
          });
        }}
        onToggleKeyboard={() => termRef?.focus()}
        onClearInput={() => {
          termRef?.clearInput();
          props.onAccessoryClearInput?.();
        }}
      />
    </View>
  );
}
