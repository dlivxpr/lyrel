import {
  Clipboard,
  cleanup,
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
  Empty,
  Icon,
  IconButton,
  Input,
  motionDuration,
  motionReducedDuration,
  Select,
  StatusPill,
  Terminal,
  type TerminalRef,
} from "../ui";
import { TerminalAccessoryBar } from "./TerminalAccessoryBar";
import {
  applyStickyModifiers,
  detectTerminalLinks,
  findTerminalMatches,
  formatDroppedPaths,
  resolveShellKind,
  stepFindIndex,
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
  /** Optional override for showing the mobile accessory bar (defaults to `!platform.desktop`). */
  forceMobileAccessory?: boolean;
  /** Stable test identifier for the pane container. */
  testID?: string;
}

const focusedTerminalPanes = new Set<string>();
const terminalPaneFindHandlers = new Map<string, () => void>();
let nextTerminalPaneSeq = 0;
let lastFocusedTerminalPaneId: string | null = null;
let unregisterTerminalFindCommand: (() => void) | null = null;
let unbindTerminalFindKeymap: (() => void) | null = null;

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
  let disposed = false;
  let attachSeq = 0;
  let subscribedTerminalId: string | null = null;

  const profiles = signal<TerminalProfileDto[]>([]);
  const selectedProfileId = signal<string | null>(props.initialProfileId ?? null);
  const activeTerminal = signal<TerminalInfoDto | null>(null);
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

  let lastCols = 80;
  let lastRows = 24;
  let hasEverClaimed = false;
  let isSubscribed = false;
  let pendingWriteChunks: string[] = [];
  let linkRefreshTimer: ReturnType<typeof setTimeout> | null = null;

  const getApi = (): HostApi | null => {
    if (hostApi) return hostApi;
    try {
      hostApi = HostRuntime.getApi(props.hostId);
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
    findOpen.set(false);
    findQuery.set("");
    findMatches.set([]);
    findActiveIndex.set(null);
    termRef?.focus();
  };

  const toggleFindBar = () => {
    const next = !findOpen();
    if (!next) {
      dismissFindBar();
    } else {
      findOpen.set(true);
      setTerminalFocusGuard(false);
    }
  };

  terminalPaneFindHandlers.set(paneId, toggleFindBar);
  if (!unregisterTerminalFindCommand) {
    unregisterTerminalFindCommand = commandBus.registerCommand({
      id: COMMAND_IDS.terminalFind,
      label: () => t("terminal.findToggle"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      shortcut: "mod+f",
      when: "terminal && !overlay && !browser_guest",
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
    unbindTerminalFindKeymap = commandBus.bindKeymap();
  }

  const writeToTerminal = (data: string) => {
    if (!data) return;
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
    sendInputBytes(formatted);
  };

  const handleDrop = (evt: { value: unknown }) => {
    const paths = extractDroppedPaths(evt.value);
    if (paths.length > 0) {
      handlePasteEscapedPaths(paths);
    }
  };

  const handleClipboardPaste = async () => {
    try {
      const text = await Clipboard.readText();
      if (text) {
        sendInputBytes(text);
      }
    } catch (err) {
      errorMessage.set(String(err));
    }
  };

  const handlePastePathFromClipboard = async () => {
    try {
      const text = await Clipboard.readText();
      const trimmed = text.trim();
      if (!trimmed) return;
      const lines = trimmed
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter((l) => l.length > 0);
      handlePasteEscapedPaths(lines);
    } catch (err) {
      errorMessage.set(String(err));
    }
  };

  const handleStreamEvent = (ev: TerminalStreamEventDto) => {
    if (disposed) return;
    props.onStreamEvent?.(ev);
    switch (ev.kind) {
      case "replayBegin":
        replayLines.set(ev.retainedHistoryLines ?? 0);
        status.set("replaying");
        pendingWriteChunks = [];
        termRef?.reset();
        break;
      case "replayComplete":
        status.set("ready");
        if (ev.data) {
          writeToTerminal(ev.data);
        }
        break;
      case "restore":
        status.set("ready");
        pendingWriteChunks = [];
        termRef?.reset();
        if (ev.data) {
          writeToTerminal(ev.data);
        }
        break;
      case "output":
        if (status() !== "ready") status.set("ready");
        if (ev.data) {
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
    if (prevSubId && prevSubId !== term.terminalId) {
      subscribedTerminalId = null;
      void api.unsubscribeTerminal(prevSubId).catch(() => {});
    }

    isSubscribed = false;
    pendingWriteChunks = [];
    activeTerminal.set(term);
    exitedInfo.set(term.alive ? null : { code: term.exitCode ?? null });
    attentionReason.set(term.attentionReason ?? null);
    errorMessage.set(null);
    status.set("connecting");
    hasEverClaimed = false;
    sizeClaimed.set(false);
    detectedLinks.set([]);

    try {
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
      props.onTerminalAttached?.(sub.terminal);
      if (status() === "connecting") {
        status.set("ready");
      }
      // Initial passive resize sync (`intent: "update"` — never steals ownership on mount).
      sendResize(lastRows, lastCols, "update");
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

  const createAndAttachTerminal = async (profileIdOverride?: string | null) => {
    const api = getApi();
    if (!api || disposed) return;
    const seq = ++attachSeq;
    status.set("creating");
    errorMessage.set(null);
    try {
      const term = await api.createTerminal({
        cwd: props.cwd,
        workspaceId: props.workspaceId,
        profileId: profileIdOverride ?? selectedProfileId() ?? undefined,
        command: props.autoCreateCommand,
        args: props.autoCreateArgs,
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
      activeTerminal.set(null);
      exitedInfo.set(null);
      attentionReason.set(null);
      sizeClaimed.set(false);
      hasEverClaimed = false;
      status.set("idle");
      termRef?.reset();
      detectedLinks.set([]);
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

  // Load Terminal profiles and attach/auto-create on mount.
  let initialized = false;
  effect(() => {
    if (initialized) return;
    initialized = true;
    const api = getApi();
    if (!api) return;

    void (async () => {
      // Guarantee the HostRuntime reactive pump is started on this engine thread
      // (safe even when TerminalPane is mounted standalone without AppShell).
      try {
        await HostRuntime.hosts();
      } catch {
        // Non-fatal if already initialized.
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
            await attachTerminal(match);
            return;
          }
          if (!disposed) {
            status.set("error");
            errorMessage.set(`Terminal ${props.initialTerminalId} is no longer running.`);
          }
          return;
        } catch (err) {
          if (!disposed) errorMessage.set(String(err));
          return;
        }
      }

      if (props.autoCreate !== false) {
        await createAndAttachTerminal();
      }
    })();
  });

  cleanup(() => {
    disposed = true;
    attachSeq += 1;
    isSubscribed = false;
    pendingWriteChunks = [];
    findEscapeStop?.();
    findEscapeStop = null;
    setTerminalFocusGuard(false);
    terminalPaneFindHandlers.delete(paneId);
    if (lastFocusedTerminalPaneId === paneId) {
      lastFocusedTerminalPaneId = null;
    }
    if (terminalPaneFindHandlers.size === 0) {
      unbindTerminalFindKeymap?.();
      unbindTerminalFindKeymap = null;
      unregisterTerminalFindCommand?.();
      unregisterTerminalFindCommand = null;
    }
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
    if (termId && hostApi) {
      void hostApi.unsubscribeTerminal(termId).catch(() => {});
    }
    hostApi?.dispose();
    hostApi = null;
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

  const findBarStyle = () => ({
    transitionDuration: reduceMotion() ? motionReducedDuration.fast : motionDuration.fast,
  });

  const isDesktop = () => platform.desktop;

  const showTerminalViewport = computed(
    () =>
      Boolean(activeTerminal()) ||
      status() === "creating" ||
      status() === "connecting",
  );

  return (
    <View
      testID={props.testID ?? "terminal-pane"}
      canDrop={() => true}
      onDrop={handleDrop}
      class="min-h-0 flex-1 bg-background text-foreground"
    >
      {/* Toolbar: profile selector, create/close, size ownership badge, guard indicator, find toggle */}
      <View
        testID="terminal-toolbar"
        class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border bg-card px-2.5 py-1.5"
      >
        <View class="flex-row flex-wrap items-center gap-2">
          <Icon name="terminal" size="sm" tone="muted-foreground" />
          <Select
            testID="terminal-profile-select"
            size={isDesktop() ? "sm" : "md"}
            items={profileItems()}
            value={selectedProfileId()}
            placeholder={t("terminal.profileLabel")}
            accessibilityLabel={t("terminal.profileLabel")}
            class="min-w-32"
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

      {/* Terminal Find Bar (shared src/ui controls, reduced-motion aware) */}
      {() =>
        findOpen() ? (
          <View
            testID="terminal-find-bar"
            class="flex-row items-center gap-2 border-b border-border bg-card px-3 py-1.5"
            style={findBarStyle()}
          >
            <Icon name="search" size="sm" tone="muted-foreground" />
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
                findEscapeStop?.();
                findEscapeStop = keymap.bind(
                  "escape",
                  () => {
                    if (findOpen()) dismissFindBar();
                  },
                  { forFocus: true },
                );
              }}
              onBlur={() => {
                findEscapeStop?.();
                findEscapeStop = null;
              }}
            />
            <Text
              testID="terminal-find-count"
              class="min-w-12 text-center text-xs text-muted-foreground tabular-nums"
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

      {/* Main Terminal Viewport */}
      <View
        testID="terminal-viewport-wrapper"
        onFocusIn={() => setTerminalFocusGuard(true)}
        onFocusOut={() => setTerminalFocusGuard(false)}
        class="min-h-0 flex-1 bg-background p-2"
      >
        {() =>
          showTerminalViewport() ? (
              <Terminal
                ref={(ref) => {
                  termRef = ref;
                  flushPendingWrites();
                }}
                testID="terminal-view"
                class="min-h-0 flex-1"
                scrollback={10_000}
                accessibilityLabel={t("terminal.accessibilityLabel")}
                onData={({ data }) => sendInputBytes(data)}
                onResize={({ cols, rows }) => {
                  lastCols = Math.max(1, cols);
                  lastRows = Math.max(1, rows);
                  // Passive resize ALWAYS sends `intent: "update"` so it never steals ownership.
                  sendResize(lastRows, lastCols, "update");
                }}
                onTitleChange={({ title }) => {
                  const current = activeTerminal();
                  if (current && title && title !== current.title) {
                    activeTerminal.set({ ...current, title });
                  }
                }}
              />
            ) : (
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
          )
        }
      </View>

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
