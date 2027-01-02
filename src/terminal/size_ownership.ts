import type { HostApi } from "lyrel-native";

export interface SizeOwnershipControllerOptions {
  useMockLayoutTimer: boolean;
  isDisposed: () => boolean;
  isSubscribed: () => boolean;
  getTerminalId: () => string | null;
  getApi: () => HostApi | null;
  onClaimedChange: (claimed: boolean) => void;
  onError: (message: string) => void;
  onResizeDispatched?: (event: {
    terminalId: string;
    rows: number;
    cols: number;
    intent: "claim" | "update";
  }) => void;
}

export interface SizeOwnershipController {
  getCols: () => number;
  getRows: () => number;
  hasInitialLayout: () => boolean;
  hasEverClaimed: () => boolean;
  resetForTerminalSwitch: (sameTerminal: boolean) => void;
  resetOnKill: () => void;
  waitForInitialLayout: () => Promise<void>;
  resolveInitialLayoutWaiters: () => void;
  recordViewportResize: (cols: number, rows: number, focused: boolean) => void;
  sendResize: (rows: number, cols: number, intent: "claim" | "update") => void;
  ensureClaimedOnInput: () => void;
  dispose: () => void;
}

/**
 * Enforces last-interacting-client-wins PTY resize ownership (`claim` on focus/interaction,
 * `update` on passive attach/resize) and coordinates initial non-zero layout waiting.
 */
export function createSizeOwnershipController(
  opts: SizeOwnershipControllerOptions,
): SizeOwnershipController {
  let lastCols = 80;
  let lastRows = 24;
  let lastDispatchedCols = 0;
  let lastDispatchedRows = 0;
  let hasInitialTerminalLayout = false;
  let initialLayoutWaiters: Array<() => void> = [];
  let initialLayoutTimer: ReturnType<typeof setTimeout> | null = null;
  let hasEverClaimed = false;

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

  const waitForInitialLayout = (): Promise<void> => {
    if (hasInitialTerminalLayout || opts.isDisposed()) return Promise.resolve();
    return new Promise((resolve) => {
      initialLayoutWaiters.push(resolve);
      // Only use the short fallback timer in mock fixture tests (`props.getApi`) where a headless
      // layout pass may not run before attach; real runtime waits for non-zero `Terminal.onResize`.
      if (opts.useMockLayoutTimer && initialLayoutTimer === null) {
        initialLayoutTimer = setTimeout(() => {
          initialLayoutTimer = null;
          resolveInitialLayoutWaiters();
        }, 150);
      }
    });
  };

  const sendResize = (rows: number, cols: number, intent: "claim" | "update") => {
    const terminalId = opts.getTerminalId();
    const api = opts.getApi();
    if (!terminalId || !api || !opts.isSubscribed()) return;
    const safeRows = Math.max(1, Math.round(rows));
    const safeCols = Math.max(1, Math.round(cols));
    if (intent === "claim") {
      opts.onClaimedChange(true);
      hasEverClaimed = true;
    }
    lastDispatchedRows = safeRows;
    lastDispatchedCols = safeCols;
    opts.onResizeDispatched?.({
      terminalId,
      rows: safeRows,
      cols: safeCols,
      intent,
    });
    void api.resizeTerminal(terminalId, safeRows, safeCols, intent).catch((err) => {
      if (!opts.isDisposed()) opts.onError(String(err));
    });
  };

  return {
    getCols: () => lastCols,
    getRows: () => lastRows,
    hasInitialLayout: () => hasInitialTerminalLayout,
    hasEverClaimed: () => hasEverClaimed,
    resetForTerminalSwitch(sameTerminal) {
      lastDispatchedCols = 0;
      lastDispatchedRows = 0;
      if (!sameTerminal) {
        hasEverClaimed = false;
        opts.onClaimedChange(false);
      }
    },
    resetOnKill() {
      opts.onClaimedChange(false);
      hasEverClaimed = false;
    },
    waitForInitialLayout,
    resolveInitialLayoutWaiters,
    recordViewportResize(cols, rows, focused) {
      if (cols <= 0 || rows <= 0) return;
      const nextCols = Math.max(1, cols);
      const nextRows = Math.max(1, rows);
      lastCols = nextCols;
      lastRows = nextRows;
      if (!hasInitialTerminalLayout) {
        resolveInitialLayoutWaiters();
      }
      if (nextCols !== lastDispatchedCols || nextRows !== lastDispatchedRows) {
        sendResize(lastRows, lastCols, hasEverClaimed || focused ? "claim" : "update");
      }
    },
    sendResize,
    ensureClaimedOnInput() {
      if (!hasEverClaimed) {
        sendResize(lastRows, lastCols, "claim");
      }
    },
    dispose() {
      resolveInitialLayoutWaiters();
    },
  };
}
