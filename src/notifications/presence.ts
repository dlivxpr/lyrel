/**
 * Presence `client_heartbeat` reporter for connected Hosts.
 *
 * Hard invariant: heartbeat delays, timeouts, or errors govern notification
 * routing ONLY and MUST NEVER block or gate `agent_stream` subscriptions,
 * timeline sync, or UI rendering.
 */
import { HostRuntime } from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";

/** Matches Daemon `PRESENCE_THRESHOLD_MS` (`3` minutes). */
export const PRESENCE_THRESHOLD_MS = 180_000;

/** Default heartbeat cadence (well below `PRESENCE_THRESHOLD_MS`). */
export const DEFAULT_HEARTBEAT_INTERVAL_MS = 45_000;

const DEFAULT_HEARTBEAT_TIMEOUT_MS = 2_500;

export type PresenceDeviceType = "desktop" | "mobile" | "web";

/** Exact wire payload matching `lyrel-protocol` `DaemonInbound::ClientHeartbeat`. */
export interface ClientHeartbeatFrame {
  readonly type: "client_heartbeat";
  readonly deviceType: PresenceDeviceType;
  readonly focusedAgentId: string | null;
  readonly focusedTerminalId: string | null;
  readonly lastActivityAt: string;
  readonly appVisible: boolean;
  readonly appVisibilityChangedAt?: string;
}

export interface PresenceFocusTarget {
  readonly focusedAgentId: string | null;
  readonly focusedTerminalId: string | null;
}

export interface PresenceReporterOptions {
  /** Device category sent on every heartbeat frame. */
  deviceType: PresenceDeviceType;
  /** Optional heartbeat cadence in milliseconds (defaults to `45_000`). */
  intervalMs?: number;
  /** Optional per-host send timeout in milliseconds (defaults to `2_500`). */
  timeoutMs?: number;
  /** Optional clock override returning epoch milliseconds. */
  now?: () => number;
  /** Returns currently connected Host IDs eligible for heartbeats. */
  listConnectedHostIds?: () => readonly string[];
  /** Best-effort frame sender. Rejections are caught and never rethrown. */
  sendHeartbeat?: (hostId: string, frame: ClientHeartbeatFrame) => Promise<void>;
}

export interface PresenceReporter {
  /** Starts periodic heartbeat reporting (idempotent). */
  start(): void;
  /** Stops periodic heartbeat reporting and clears timers. */
  stop(): void;
  /** Updates the currently focused Agent session or Terminal ID. */
  reportFocus(target: PresenceFocusTarget): void;
  /** Updates foreground visibility (`appVisible`) and records transition timestamp. */
  reportVisibility(visible: boolean): void;
  /** Updates `lastActivityAt` to the current clock time. */
  reportActivity(): void;
  /** Sends a best-effort heartbeat immediately to all connected Hosts. */
  flushNow(): Promise<void>;
  /** Returns the latest redacted/bounded heartbeat error, if any (diagnostic only). */
  lastError(): string | null;
  /** Returns the current presence snapshot without side effects. */
  snapshot(): ClientHeartbeatFrame;
}

/** Maps runtime platform info into the wire `deviceType` string. */
export function resolveDeviceType(info: { desktop: boolean; os: string }): PresenceDeviceType {
  if (info.os === "web") return "web";
  return info.desktop ? "desktop" : "mobile";
}

function defaultListConnectedHostIds(): string[] {
  return hostsMirror()
    .filter((h) => h.state === "connected")
    .map((h) => h.hostId);
}

async function defaultSendHeartbeat(hostId: string, frame: ClientHeartbeatFrame): Promise<void> {
  const api = HostRuntime.getApi(hostId);
  try {
    // Fire-and-forget notification semantics: daemon sends no reply on success.
    api.sendNotification(frame as unknown as Record<string, unknown>);
  } finally {
    api.dispose();
  }
}

function withTimeout(promise: Promise<void>, timeoutMs: number): Promise<void> {
  if (timeoutMs <= 0) return promise;
  return new Promise<void>((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      reject(new Error(`client_heartbeat timeout after ${timeoutMs}ms`));
    }, timeoutMs);
    promise.then(
      () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve();
      },
      (err) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(err);
      },
    );
  });
}

/**
 * Creates a fail-open `client_heartbeat` reporter. Errors, timeouts, and offline
 * Hosts are absorbed into `lastError()` and NEVER propagate or block UI/streams.
 */
export function createPresenceReporter(options: PresenceReporterOptions): PresenceReporter {
  const now = options.now ?? (() => Date.now());
  const intervalMs = options.intervalMs ?? DEFAULT_HEARTBEAT_INTERVAL_MS;
  const timeoutMs = options.timeoutMs ?? DEFAULT_HEARTBEAT_TIMEOUT_MS;
  const listConnectedHostIds = options.listConnectedHostIds ?? defaultListConnectedHostIds;
  const sendHeartbeat = options.sendHeartbeat ?? defaultSendHeartbeat;

  let focusedAgentId: string | null = null;
  let focusedTerminalId: string | null = null;
  let appVisible = true;
  let lastActivityMs = now();
  let appVisibilityChangedAt: string | undefined;
  let lastErr: string | null = null;
  let timer: ReturnType<typeof setInterval> | null = null;
  let stopped = false;

  const snapshot = (): ClientHeartbeatFrame => {
    const base: ClientHeartbeatFrame = {
      type: "client_heartbeat",
      deviceType: options.deviceType,
      focusedAgentId,
      focusedTerminalId,
      lastActivityAt: new Date(lastActivityMs).toISOString(),
      appVisible,
    };
    return appVisibilityChangedAt ? { ...base, appVisibilityChangedAt } : base;
  };

  const flushNow = async (): Promise<void> => {
    if (stopped) return;
    let hostIds: readonly string[];
    try {
      hostIds = listConnectedHostIds();
    } catch (err) {
      lastErr = err instanceof Error ? err.message : String(err);
      return;
    }
    if (hostIds.length === 0) return;

    const frame = snapshot();
    let firstError: string | null = null;
    await Promise.all(
      hostIds.map(async (hostId) => {
        try {
          await withTimeout(sendHeartbeat(hostId, frame), timeoutMs);
        } catch (err) {
          if (!firstError) {
            firstError = err instanceof Error ? err.message : String(err);
          }
        }
      }),
    );
    lastErr = firstError;
  };

  const start = (): void => {
    if (timer !== null) return;
    stopped = false;
    queueMicrotask(() => {
      if (!stopped) void flushNow();
    });
    timer = setInterval(() => {
      void flushNow();
    }, intervalMs);
  };

  const stop = (): void => {
    stopped = true;
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  };

  const reportFocus = (target: PresenceFocusTarget): void => {
    focusedAgentId = target.focusedAgentId?.trim() || null;
    focusedTerminalId = target.focusedTerminalId?.trim() || null;
  };

  const reportVisibility = (visible: boolean): void => {
    if (appVisible === visible) return;
    appVisible = visible;
    appVisibilityChangedAt = new Date(now()).toISOString();
  };

  const reportActivity = (): void => {
    lastActivityMs = now();
  };

  return {
    start,
    stop,
    reportFocus,
    reportVisibility,
    reportActivity,
    flushNow,
    lastError: () => lastErr,
    snapshot,
  };
}
