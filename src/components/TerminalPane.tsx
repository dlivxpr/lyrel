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
  token,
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
import { registerTerminalFocusShortcuts } from "../terminal/focus_shortcut_router";
import {
  createRetainedOutputBuffer,
  querySurvivingWorkspaceTerminals,
  subscribeHostRuntimeReconnect,
} from "../terminal/pty_session_controller";
import { createSizeOwnershipController } from "../terminal/size_ownership";
import { TerminalToolbar } from "../terminal/TerminalToolbar";
import {
  buildTerminalPalette,
  Button,
  ContextMenu,
  Empty,
  Icon,
  IconButton,
  Input,
  MenuItem,
  MenuSeparator,
  motionDuration,
  motionReducedDuration,
  Terminal,
  Tooltip,
  type TerminalRef,
} from "../ui";
import { TerminalAccessoryBar } from "./TerminalAccessoryBar";
import {
  applyStickyModifiers,
  blockedKindIcon,
  detectBracketedPasteMode,
  detectTerminalLinks,
  encodeTerminalPaste,
  extractFileDropPaths,
  extractTerminalProgramStatus,
  findTerminalMatches,
  formatBlockedKindLabel,
  formatDroppedPaths,
  formatProgramStatusTooltip,
  parseTerminalChangedPayload,
  resolveInheritedTerminalCwd,
  resolveShellKind,
  selectSurvivingTerminals,
  stepFindIndex,
  type ParsedTerminalChangedPayload,
  type TerminalFindMatch,
  type TerminalLink,
  type TerminalProgramStatusSummary,
} from "./terminal_utils";

function mergeTerminalChangedDto(
  base: TerminalInfoDto,
  updated: NonNullable<ParsedTerminalChangedPayload["terminal"]>,
): TerminalInfoDto {
  const nextTitle =
    typeof updated.title === "string" && updated.title.trim().length > 0
      ? updated.title
      : base.title;
  return {
    ...base,
    title: nextTitle,
    cwd: updated.cwd,
    rows: typeof updated.rows === "number" ? updated.rows : base.rows,
    cols: typeof updated.cols === "number" ? updated.cols : base.cols,
    alive: typeof updated.alive === "boolean" ? updated.alive : base.alive,
    exitCode: updated.exitCode !== undefined ? updated.exitCode : base.exitCode,
    latestRevision:
      typeof updated.latestRevision === "number" ? updated.latestRevision : base.latestRevision,
    activityState:
      typeof updated.activityState === "string" ? updated.activityState : base.activityState,
    requiresAttention:
      typeof updated.requiresAttention === "boolean"
        ? updated.requiresAttention
        : base.requiresAttention,
    attentionReason:
      updated.attentionReason !== undefined ? updated.attentionReason : base.attentionReason,
    lastExitCode:
      updated.lastExitCode !== undefined ? updated.lastExitCode : base.lastExitCode,
    programApp: updated.programApp,
    blockedKind: updated.blockedKind,
    progress: updated.progress,
    statusMessage: updated.statusMessage,
    statusTitle: updated.statusTitle,
  };
}

export interface TerminalPaneProps {
  /** Target host ID owning the **Daemon** / **Terminal worker**. */
  hostId: string;
  /** Workspace root working directory used as fallback when launching new **Terminals**. */
  cwd: string;
  /** Optional inherited initial working directory for the first auto-created **Terminal** (e.g. from split). */
  initialCwd?: string;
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
  /** Optional hook reporting copy-last-command-output invocations for verification. */
  onCommandOutputCopied?: (event: {
    output: string | null;
    exitCode: number | null;
    running: boolean;
    truncated: boolean;
  }) => void;
  /** Optional override for showing the mobile accessory bar (defaults to `!platform.desktop`). */
  forceMobileAccessory?: boolean;
  /** Optional split-pane callback invoked from the toolbar/context-menu split action with inherited live `cwd`. */
  onSplitTerminal?: (direction: "right" | "down", cwd?: string) => void;
  /** Callback fired when PTY emits an OSC window/tab title change (`>_ ...`). */
  onTitleChange?: (title: string) => void;
  /** Callback fired when OSC 7 / OSC 9;9 updates or clears the active terminal's working directory. */
  onCwdChange?: (cwd: string | null) => void;
  /** Callback fired when OSC 7501 **Program status** summary updates or clears on the active terminal. */
  onProgramStatusChange?: (summary: TerminalProgramStatusSummary | null) => void;
  /** Controls whether the top profile/controls toolbar renders (defaults to `true`; set `false` for clean canvas inside DockArea). */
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
 */
export function TerminalPane(props: TerminalPaneProps): JSX.Element {
  let termRef: TerminalRef | null = null;
  let hostApi: HostApi | null = null;
  let streamStop: (() => void) | null = null;
  let findEscapeStop: (() => void) | null = null;
  let findPrevStop: (() => void) | null = null;
  let disposed = false;
  let attachSeq = 0;
  let commandOutputSeq = 0;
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
  const commandOutputFeedback = signal<{ kind: "copied" | "empty"; message: string } | null>(null);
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

  let lastCopyShortcutAt = 0;
  let lastPasteShortcutAt = 0;
  let pendingRestoreFocus = false;
  let isSubscribed = false;
  let bracketedPaste = false;
  let selectedText = "";
  let pendingWriteChunks: string[] = [];
  let linkRefreshTimer: ReturnType<typeof setTimeout> | null = null;
  let feedbackTimer: ReturnType<typeof setTimeout> | null = null;
  let runtimeEventStop: (() => void) | null = null;
  const retainedOutput = createRetainedOutputBuffer();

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

  const sizeOwnership = createSizeOwnershipController({
    useMockLayoutTimer: Boolean(props.getApi),
    isDisposed: () => disposed,
    isSubscribed: () => isSubscribed,
    getTerminalId: () => activeTerminal()?.terminalId ?? null,
    getApi,
    onClaimedChange: (claimed) => sizeClaimed.set(claimed),
    onError: (msg) => errorMessage.set(msg),
    onResizeDispatched: props.onResizeDispatched,
  });

  const activeShellKind = () => {
    const pid = selectedProfileId() ?? activeTerminal()?.profileId ?? null;
    const found = profiles().find((p) => p.id === pid);
    return resolveShellKind(found?.shell ?? pid, platform.os === "windows");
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
    focusShortcuts.setFocused(true);
    termRef?.focus();
  };

  const toggleFindBar = () => {
    const next = !findOpen();
    if (!next) {
      dismissFindBar();
    } else {
      findOpen.set(true);
      focusShortcuts.setFocused(false);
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

  const showCommandOutputFeedback = (kind: "copied" | "empty", message: string) => {
    if (feedbackTimer !== null) {
      clearTimeout(feedbackTimer);
      feedbackTimer = null;
    }
    commandOutputFeedback.set({ kind, message });
    feedbackTimer = setTimeout(() => {
      feedbackTimer = null;
      if (!disposed) commandOutputFeedback.set(null);
    }, 4_000);
  };

  const handleCopyLastCommandOutput = async () => {
    const term = activeTerminal();
    const api = getApi();
    if (!term || !api || disposed) return;
    const requestedId = term.terminalId;
    const reqSeq = ++commandOutputSeq;
    try {
      const res = await api.getTerminalCommandOutput(requestedId);
      if (disposed || reqSeq !== commandOutputSeq || activeTerminal()?.terminalId !== requestedId) {
        return;
      }
      const text = res.output ?? null;
      props.onCommandOutputCopied?.({
        output: text,
        exitCode: res.exitCode ?? null,
        running: res.running,
        truncated: res.truncated,
      });
      if (text && text.length > 0) {
        await Clipboard.writeText(text);
        if (disposed || reqSeq !== commandOutputSeq) return;
        showCommandOutputFeedback(
          "copied",
          res.truncated
            ? t("terminal.copyLastCommandOutputTruncated")
            : t("terminal.copyLastCommandOutputCopied"),
        );
      } else {
        showCommandOutputFeedback("empty", t("terminal.copyLastCommandOutputEmpty"));
      }
    } catch (err) {
      if (!disposed && reqSeq === commandOutputSeq) errorMessage.set(String(err));
    }
  };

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

  const focusShortcuts = registerTerminalFocusShortcuts({
    onToggleFind: toggleFindBar,
    onNewTab: () => {
      void createAndAttachTerminal(selectedProfileId());
    },
    onCopy: triggerCopyFromShortcut,
    onPaste: triggerPasteFromShortcut,
    isDisposed: () => disposed,
    isFocused: () => focused(),
    isFindOpen: () => findOpen(),
    onFocusedChange: (active) => focused.set(active),
  });

  const showTerminalViewport = computed(
    () =>
      Boolean(activeTerminal()) ||
      resolvingInitialTerminal() ||
      status() === "creating" ||
      status() === "connecting",
  );

  const remountTerminalViewport = (restoreFocus: boolean) => {
    if (disposed || !showTerminalViewport()) return;
    if (restoreFocus) pendingRestoreFocus = true;
    pendingWriteChunks = retainedOutput.snapshot();
    termRef = null;
    terminalMountEpoch.update((n) => n + 1);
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

  const writeToTerminal = (data: string) => {
    if (!data) return;
    retainedOutput.record(data);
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

  const claimFocusAndSize = () => {
    focusShortcuts.setFocused(true);
    const term = activeTerminal();
    if (!term) return;
    const api = getApi();
    if (api) {
      void api.focusTerminal(term.terminalId).then(
        () => {
          if (!disposed) attentionReason.set(null);
        },
        () => {},
      );
    }
    sizeOwnership.sendResize(sizeOwnership.getRows(), sizeOwnership.getCols(), "claim");
    termRef?.focus();
  };

  const claimSizeOnInteraction = (focusTerminalView: boolean) => {
    const wasFocused = focused();
    focusShortcuts.setFocused(true);
    if (isSubscribed && (!sizeOwnership.hasEverClaimed() || !sizeClaimed())) {
      const term = activeTerminal();
      const api = getApi();
      if (term && api) {
        void api.focusTerminal(term.terminalId).then(
          () => {
            if (!disposed) attentionReason.set(null);
          },
          () => {},
        );
      }
      sizeOwnership.sendResize(sizeOwnership.getRows(), sizeOwnership.getCols(), "claim");
    }
    if (focusTerminalView && !wasFocused) {
      termRef?.focus();
    }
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

    sizeOwnership.ensureClaimedOnInput();
    focusShortcuts.setFocused(true);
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
    retainedOutput.reset();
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
        retainedOutput.reset();
        termRef?.reset();
        break;
      case "replayComplete":
        status.set("ready");
        if (ev.data) {
          bracketedPaste = detectBracketedPasteMode(ev.data, bracketedPaste);
          writeToTerminal(ev.data);
        }
        if (
          sizeOwnership.hasInitialLayout() &&
          ((typeof ev.rows === "number" && ev.rows !== sizeOwnership.getRows()) ||
            (typeof ev.cols === "number" && ev.cols !== sizeOwnership.getCols()))
        ) {
          sizeOwnership.sendResize(
            sizeOwnership.getRows(),
            sizeOwnership.getCols(),
            sizeOwnership.hasEverClaimed() || focused() ? "claim" : "update",
          );
        }
        break;
      case "restore":
        status.set("ready");
        bracketedPaste = false;
        pendingWriteChunks = [];
        retainedOutput.reset();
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
      case "attention": {
        const nextReason = ev.reason ?? null;
        if (nextReason === "finished" && focused()) {
          attentionReason.set(null);
          const current = activeTerminal();
          const api = getApi();
          if (current && api) {
            void api.focusTerminal(current.terminalId).catch(() => {});
          }
          break;
        }
        attentionReason.set(nextReason);
        break;
      }
      case "changed": {
        if (ev.reason === "removed") break;
        const parsed = parseTerminalChangedPayload(ev.data);
        const updated = parsed?.terminal;
        if (!updated) break;
        const current = activeTerminal();
        if (!current) break;
        let merged = mergeTerminalChangedDto(current, updated);
        if (merged.attentionReason === "finished" && focused()) {
          merged = {
            ...merged,
            requiresAttention: false,
            attentionReason: null,
          };
          const api = getApi();
          if (api) {
            void api.focusTerminal(merged.terminalId).catch(() => {});
          }
        }
        activeTerminal.set(merged);
        attentionReason.set(merged.attentionReason ?? null);
        terminalTabs.update((prev) =>
          prev.map((item) => (item.terminalId === merged.terminalId ? merged : item)),
        );
        if ((merged.cwd ?? null) !== (current.cwd ?? null)) {
          props.onCwdChange?.(merged.cwd ?? null);
        }
        if (merged.title !== current.title) {
          props.onTitleChange?.(merged.title);
        }
        props.onProgramStatusChange?.(extractTerminalProgramStatus(merged));
        break;
      }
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

  const mountApi = getApi();
  if (mountApi) {
    try {
      streamStop = mountApi.onTerminalEvent("*", (ev) => {
        const current = activeTerminal();
        if (current && ev.terminalId === current.terminalId) {
          handleStreamEvent(ev);
          return;
        }
        if (ev.kind === "changed" && ev.reason !== "removed") {
          const parsed = parseTerminalChangedPayload(ev.data);
          const updated = parsed?.terminal;
          if (!updated) return;
          terminalTabs.update((prev) =>
            prev.map((item) =>
              item.terminalId === ev.terminalId ? mergeTerminalChangedDto(item, updated) : item,
            ),
          );
        }
      });
    } catch (err) {
      errorMessage.set(String(err));
      status.set("error");
    }
  }

  const syncTerminalPalette = (terminalId?: string | null) => {
    const tid = terminalId ?? activeTerminal()?.terminalId ?? null;
    const api = getApi();
    if (!tid || !api || disposed) return;
    if (typeof api.sendTerminalPalette !== "function") return;
    const palette = buildTerminalPalette(colorScheme() === "dark");
    void api
      .sendTerminalPalette(tid, palette, focused() ? "claim" : "update")
      .catch(() => {});
  };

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
    retainedOutput.reset();
    sizeOwnership.resetForTerminalSwitch(sameTerminal);
    resolvingInitialTerminal.set(false);
    activeTerminal.set(term);
    exitedInfo.set(term.alive ? null : { code: term.exitCode ?? null });
    attentionReason.set(term.attentionReason ?? null);
    errorMessage.set(null);
    status.set("connecting");
    detectedLinks.set([]);

    try {
      await sizeOwnership.waitForInitialLayout();
      if (disposed || seq !== attachSeq) return;
      const sub = await api.subscribeTerminal(term.terminalId, null);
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
      props.onCwdChange?.(sub.terminal.cwd ?? null);
      props.onProgramStatusChange?.(extractTerminalProgramStatus(sub.terminal));
      if (status() === "connecting") {
        status.set("ready");
      }
      syncTerminalPalette(sub.terminal.terminalId);
      sizeOwnership.sendResize(
        sizeOwnership.getRows(),
        sizeOwnership.getCols(),
        sizeOwnership.hasEverClaimed() || focused() ? "claim" : "update",
      );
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

  const resolveSplitOrNewCwd = (): string => {
    const current = activeTerminal();
    if (current) {
      return resolveInheritedTerminalCwd(current.cwd, props.cwd);
    }
    return resolveInheritedTerminalCwd(props.initialCwd, props.cwd);
  };

  const triggerSplitTerminal = (direction: "right" | "down") => {
    props.onSplitTerminal?.(direction, resolveSplitOrNewCwd());
  };

  const createAndAttachTerminal = async (
    profileIdOverride?: string | null,
    launchOverride?: { command?: string; args?: string[]; cwd?: string },
  ) => {
    const api = getApi();
    if (!api || disposed) {
      resolvingInitialTerminal.set(false);
      return;
    }
    const seq = ++attachSeq;
    const launchCwd = resolveInheritedTerminalCwd(
      launchOverride?.cwd ?? (activeTerminal() ? activeTerminal()?.cwd : props.initialCwd),
      props.cwd,
    );
    resolvingInitialTerminal.set(false);
    status.set("creating");
    errorMessage.set(null);
    try {
      await sizeOwnership.waitForInitialLayout();
      if (disposed || seq !== attachSeq) return;
      const term = await api.createTerminal({
        cwd: launchCwd,
        workspaceId: props.workspaceId,
        profileId: profileIdOverride ?? selectedProfileId() ?? undefined,
        command: launchOverride?.command ?? props.autoCreateCommand,
        args: launchOverride?.args ?? props.autoCreateArgs,
        rows: sizeOwnership.getRows(),
        cols: sizeOwnership.getCols(),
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
      sizeOwnership.resetOnKill();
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
      const preferredId = activeTerminal()?.terminalId ?? props.initialTerminalId ?? null;
      const result = await querySurvivingWorkspaceTerminals(api, props.workspaceId, preferredId);
      if (disposed) return false;
      if (result.recovered && result.active) {
        terminalTabs.set(result.tabs);
        if (isSubscribed && subscribedTerminalId === result.active.terminalId) {
          resolvingInitialTerminal.set(false);
          activeTerminal.set(result.active);
          return true;
        }
        await attachTerminal(result.active);
        return true;
      }
      return false;
    } catch (err) {
      if (!disposed) errorMessage.set(String(err));
      return false;
    }
  };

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
        if (!props.getApi && !runtimeEventStop) {
          try {
            const stop = await subscribeHostRuntimeReconnect(props.hostId, () => {
              if (disposed) return;
              const currentApi = getApi();
              if (currentApi) {
                void recoverWorkspaceTerminals(currentApi);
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

  let lastObservedColorScheme = colorScheme();
  let lastObservedThemeKey = `${token("background")}|${token("foreground")}`;
  effect(() => {
    const scheme = colorScheme();
    const themeKey = `${token("background")}|${token("foreground")}`;
    const schemeChanged = scheme !== lastObservedColorScheme;
    const themeChanged = themeKey !== lastObservedThemeKey;
    if (!schemeChanged && !themeChanged) return;
    lastObservedColorScheme = scheme;
    lastObservedThemeKey = themeKey;
    queueMicrotask(() => {
      if (disposed) return;
      if (isSubscribed) {
        syncTerminalPalette();
      }
      if (schemeChanged && retainedOutput.hasOutput() && showTerminalViewport()) {
        remountTerminalViewport(focused());
      }
    });
  });

  cleanup(() => {
    disposed = true;
    attachSeq += 1;
    isSubscribed = false;
    pendingWriteChunks = [];
    runtimeEventStop?.();
    runtimeEventStop = null;
    findEscapeStop?.();
    findEscapeStop = null;
    findPrevStop?.();
    findPrevStop = null;
    focusShortcuts.dispose();
    sizeOwnership.dispose();
    if (linkRefreshTimer !== null) {
      clearTimeout(linkRefreshTimer);
      linkRefreshTimer = null;
    }
    if (feedbackTimer !== null) {
      clearTimeout(feedbackTimer);
      feedbackTimer = null;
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

  return (
    <View
      testID={props.testID ?? "terminal-pane"}
      canDrop={() => true}
      onDrop={handleDrop}
      onFileDrop={handleFileDrop}
      class="min-h-0 flex-1 bg-background text-foreground"
    >
      {() =>
        props.showToolbar === false ? null : (
          <TerminalToolbar
            isDesktop={isDesktop()}
            isReducedMotion={isReducedMotion()}
            profiles={profiles()}
            selectedProfileId={selectedProfileId()}
            activeTerminal={activeTerminal()}
            creating={status() === "creating"}
            sizeClaimed={sizeClaimed()}
            focused={focused()}
            attentionReason={attentionReason()}
            exitedInfo={exitedInfo()}
            findOpen={findOpen()}
            hasSplitHandler={Boolean(props.onSplitTerminal)}
            hasCloseHandler={Boolean(props.onClose)}
            onSelectProfile={(value) => selectedProfileId.set(value)}
            onCreateTerminal={(profileId, launch) => void createAndAttachTerminal(profileId, launch)}
            onSplitTerminal={(dir) => triggerSplitTerminal(dir)}
            onClaimFocusAndSize={claimFocusAndSize}
            onPastePath={() => void handlePastePathFromClipboard()}
            onToggleFind={toggleFindBar}
            onCopy={() => void handleCopySelection()}
            onCopyLastCommandOutput={() => void handleCopyLastCommandOutput()}
            onPaste={() => void handleClipboardPaste()}
            onClearBuffer={clearTerminalBuffer}
            onKill={() => void killActiveTerminal()}
            onClose={() => props.onClose?.()}
          />
        )
      }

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

      {() => {
        const fb = commandOutputFeedback();
        if (!fb) return null;
        return (
          <View
            testID="terminal-command-output-feedback"
            role="status"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-muted px-3 py-1"
            style={findBarStyle()}
          >
            <Text
              class={
                fb.kind === "copied"
                  ? "min-w-0 flex-1 text-xs text-foreground"
                  : "min-w-0 flex-1 text-xs text-muted-foreground"
              }
            >
              {fb.message}
            </Text>
            <IconButton
              testID="terminal-command-output-feedback-dismiss"
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("ui.dismiss")}
              onPress={() => {
                if (feedbackTimer !== null) {
                  clearTimeout(feedbackTimer);
                  feedbackTimer = null;
                }
                commandOutputFeedback.set(null);
              }}
            />
          </View>
        );
      }}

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
              const tabCwd = item.cwd?.trim() || null;
              const summary = extractTerminalProgramStatus(item);
              const blocked = summary?.blockedKind ?? null;
              const blockedText = blocked ? formatBlockedKindLabel(blocked) : null;
              const progress = typeof summary?.progress === "number" ? summary.progress : null;
              const statusTooltip = formatProgramStatusTooltip(summary, blockedText);
              const tooltipParts: string[] = [];
              if (statusTooltip) tooltipParts.push(statusTooltip);
              if (tabCwd) tooltipParts.push(t("terminal.cwdTooltip", { cwd: tabCwd }));
              const fullTooltip = tooltipParts.join("\n");
              const titleText =
                item.title?.trim() || `${t("workspace.tabs.fallback.terminal")} ${idx + 1}`;

              const btn = (
                <View class="relative overflow-hidden rounded-full">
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
                    <View class="flex-row items-center gap-1">
                      {blocked && blockedText ? (
                        <View
                          testID={`terminal-tab-blocked-${item.terminalId}`}
                          accessibilityLabel={
                            statusTooltip ??
                            t("terminal.programStatus.blockedA11y", {
                              reason: blockedText,
                            })
                          }
                        >
                          <Icon name={blockedKindIcon(blocked)} size="xs" tone="warning" />
                        </View>
                      ) : null}
                      <Text class="text-xs">{titleText}</Text>
                      {progress !== null ? (
                        <Text
                          testID={`terminal-tab-progress-${item.terminalId}`}
                          class="text-xs font-medium tabular-nums text-muted-foreground"
                        >
                          {t("terminal.programStatus.progressLabel", { progress })}
                        </Text>
                      ) : null}
                    </View>
                  </Button>
                  {progress !== null ? (
                    <View class="pointer-events-none absolute bottom-0.5 left-3 right-3 h-0.5 overflow-hidden rounded-full bg-muted/60">
                      <View
                        testID={`terminal-tab-progress-bar-${item.terminalId}`}
                        class={
                          blocked
                            ? "h-full rounded-full bg-warning"
                            : "h-full rounded-full bg-primary"
                        }
                        style={{
                          width: `${progress}%`,
                          transitionDuration: isReducedMotion()
                            ? motionReducedDuration.instant
                            : motionDuration.fast,
                        }}
                      />
                    </View>
                  ) : null}
                </View>
              );
              return fullTooltip ? (
                <View
                  tooltip={
                    <Tooltip placement="bottom" reducedMotion={isReducedMotion()}>
                      {fullTooltip}
                    </Tooltip>
                  }
                >
                  {btn}
                </View>
              ) : (
                btn
              );
            })}
          </View>
        );
      }}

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
            onFocusOut={() => focusShortcuts.setFocused(false)}
            onPressDown={() => {
              if (!findOpen()) claimSizeOnInteraction(true);
            }}
            onKeyDown={(e) => {
              if (disposed || !focused() || findOpen() || commandBus.context().overlay) return;
              const m = e.modifiers;
              if (!m.control || !m.shift || m.alt || m.platform) return;
              const k = e.key.toLowerCase();
              if (k === "c" || e.code === "KeyC") {
                focusShortcuts.setFocused(true);
                triggerCopyFromShortcut();
              } else if (k === "v" || e.code === "KeyV") {
                focusShortcuts.setFocused(true);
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
                        focusShortcuts.setFocused(true);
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
                  onResize={({ cols, rows }) =>
                    sizeOwnership.recordViewportResize(cols, rows, focused())
                  }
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
          testID="terminal-ctx-copy-last-command-output"
          icon="file-text"
          reducedMotion={isReducedMotion()}
          disabled={!activeTerminal()}
          onSelect={() => void handleCopyLastCommandOutput()}
        >
          {t("terminal.copyLastCommandOutput")}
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
            onSelect={() => triggerSplitTerminal("right")}
          >
            {t("terminal.splitVertical")}
          </MenuItem>
        ) : null}
        {props.onSplitTerminal ? (
          <MenuItem
            testID="terminal-ctx-split-down"
            icon="rows-2"
            reducedMotion={isReducedMotion()}
            onSelect={() => triggerSplitTerminal("down")}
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
