/**
 * Synchronizes mobile APNs/FCM push tokens from `lyrel-native` `PushBridge` to
 * connected Hosts via `register_push_token` and `push.unregister.request`.
 *
 * Gracefully degrades to live-connection local notifications without errors
 * when `PushBridge.status().availability === "fcmDisabled"` (e.g. Android
 * F-Droid / no-FCM builds) or `"unavailable"` (Desktop / Web).
 */
import {
  HostRuntime,
  PushBridge,
  type PushBridgeStatusDto,
  type PushTokenChangeEventDto,
  type PushTokenRecordDto,
} from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";
import { toWirePushPreferences, type NotificationPreferences } from "./preferences";

/** Narrow injectable adapter matching `PushBridgeModule` for deterministic tests. */
export interface PushBridgeAdapter {
  status(): PushBridgeStatusDto;
  currentToken(): PushTokenRecordDto | null;
  pollChanges(afterRevision?: number | null): PushTokenChangeEventDto[];
  onTokenChange(listener: (event: PushTokenChangeEventDto) => void): Promise<() => void>;
  registerToken(): Promise<PushTokenRecordDto>;
  unregisterToken(): Promise<boolean>;
}

const defaultPushBridgeAdapter: PushBridgeAdapter = {
  status: () => PushBridge.status(),
  currentToken: () => PushBridge.currentToken(),
  pollChanges: (afterRevision) => PushBridge.pollChanges(afterRevision ?? null),
  onTokenChange: (listener) => PushBridge.onTokenChange(listener),
  registerToken: () => PushBridge.registerToken(),
  unregisterToken: () => PushBridge.unregisterToken(),
};

export interface PushTokenSyncOptions {
  /** Optional `PushBridge` adapter override (defaults to `lyrel-native` `PushBridge`). */
  bridge?: PushBridgeAdapter;
  /** Returns currently connected Host IDs eligible for push token sync. */
  listConnectedHostIds?: () => readonly string[];
  /** Returns the current persisted notification preferences. */
  getPreferences: () => NotificationPreferences;
  /** Optional low-level RPC frame sender override (defaults to `HostApi.rawRpc`). */
  sendFrame?: (hostId: string, frame: Record<string, unknown>) => Promise<void>;
  /**
   * Optional reply-less notification frame sender override for `register_push_token`
   * (defaults to `sendFrame` if provided, otherwise `HostApi.sendNotification`).
   */
  sendNotification?: (hostId: string, frame: Record<string, unknown>) => Promise<void>;
}

export interface PushTokenSync {
  /** Reads status, replays buffered `pollChanges`, and subscribes to `onTokenChange`. */
  start(): Promise<PushBridgeStatusDto>;
  /** Unsubscribes from `PushBridge` token updates. */
  stop(): void;
  /** Current bridge availability snapshot. */
  status(): PushBridgeStatusDto;
  /** `true` when remote push is disabled/unavailable and live-connection local fallback is active. */
  isDegradedLocalOnly(): boolean;
  /** Re-sends `register_push_token` with the latest preferences if a token is active. */
  syncPreferences(): Promise<void>;
  /** Requests native APNs/FCM token registration when available. */
  requestNativeToken(): Promise<PushTokenRecordDto | null>;
  /** Unregisters the active push token on all connected Hosts and locally. */
  unregisterAll(): Promise<void>;
  /** Latest redacted error string from sync operations, if any. */
  lastError(): string | null;
}

function defaultListConnectedHostIds(): string[] {
  return hostsMirror()
    .filter((h) => h.state === "connected")
    .map((h) => h.hostId);
}

async function defaultSendFrame(hostId: string, frame: Record<string, unknown>): Promise<void> {
  const api = HostRuntime.getApi(hostId);
  try {
    await api.rawRpc(frame, true, 5_000);
  } finally {
    api.dispose();
  }
}

async function defaultSendNotification(
  hostId: string,
  frame: Record<string, unknown>,
): Promise<void> {
  const api = HostRuntime.getApi(hostId);
  try {
    api.sendNotification(frame);
  } finally {
    api.dispose();
  }
}

let reqSeq = 0;

function nextRequestId(): string {
  reqSeq += 1;
  return `push_unreg_${Date.now()}_${reqSeq}`;
}

function scrubError(err: unknown): string {
  const msg = err instanceof Error ? err.message : String(err);
  // Ensure push tokens are never echoed verbatim into diagnostic error strings.
  return msg.replace(/[A-Za-z0-9_:-]{48,}/g, "[redacted]");
}

/** Creates a managed `PushBridge` -> Daemon synchronization controller. */
export function createPushTokenSync(options: PushTokenSyncOptions): PushTokenSync {
  const bridge = options.bridge ?? defaultPushBridgeAdapter;
  const listConnectedHostIds = options.listConnectedHostIds ?? defaultListConnectedHostIds;
  const sendFrame = options.sendFrame ?? defaultSendFrame;
  const sendNotification =
    options.sendNotification ?? options.sendFrame ?? defaultSendNotification;

  let lastRevision = 0;
  let activeToken: string | null = null;
  let currentStatus: PushBridgeStatusDto = {
    availability: "unavailable",
    provider: "none",
    platform: "web",
    fcmDisabled: false,
    registered: false,
    reason: null,
  };
  let lastErr: string | null = null;
  let stopListener: (() => void) | null = null;
  let started = false;
  let disposed = false;

  const refreshStatus = (): PushBridgeStatusDto => {
    try {
      currentStatus = bridge.status();
    } catch {
      currentStatus = {
        availability: "unavailable",
        provider: "none",
        platform: "unknown",
        fcmDisabled: false,
        registered: false,
        reason: "PushBridge unavailable",
      };
    }
    return currentStatus;
  };

  const broadcastRegister = async (token: string): Promise<void> => {
    const trimmed = token.trim();
    if (!trimmed) return;
    const hostIds = listConnectedHostIds();
    if (hostIds.length === 0) return;
    const frame: Record<string, unknown> = {
      type: "register_push_token",
      token: trimmed,
      preferences: toWirePushPreferences(options.getPreferences()),
    };
    let firstErr: string | null = null;
    await Promise.all(
      hostIds.map(async (hostId) => {
        try {
          await sendNotification(hostId, frame);
        } catch (err) {
          if (!firstErr) firstErr = scrubError(err);
        }
      }),
    );
    lastErr = firstErr;
  };

  const broadcastUnregister = async (token: string): Promise<void> => {
    const trimmed = token.trim();
    if (!trimmed) return;
    const hostIds = listConnectedHostIds();
    if (hostIds.length === 0) return;
    const frame: Record<string, unknown> = {
      type: "push.unregister.request",
      token: trimmed,
      requestId: nextRequestId(),
    };
    let firstErr: string | null = null;
    await Promise.all(
      hostIds.map(async (hostId) => {
        try {
          await sendFrame(hostId, frame);
        } catch (err) {
          if (!firstErr) firstErr = scrubError(err);
        }
      }),
    );
    lastErr = firstErr;
  };

  const handleChangeEvent = async (event: PushTokenChangeEventDto): Promise<void> => {
    if (disposed) return;
    if (event.revision <= lastRevision) return;
    lastRevision = event.revision;
    refreshStatus();

    if ((event.kind === "registered" || event.kind === "changed") && event.record?.token) {
      activeToken = event.record.token;
      await broadcastRegister(activeToken);
      return;
    }

    if (event.kind === "cleared") {
      const prev = event.previousToken ?? activeToken;
      activeToken = null;
      if (prev) {
        await broadcastUnregister(prev);
      }
    }
  };

  const start = async (): Promise<PushBridgeStatusDto> => {
    const st = refreshStatus();
    if (started) return st;
    started = true;
    disposed = false;

    // Graceful degradation for F-Droid/no-FCM and non-mobile platforms.
    if (st.availability !== "available") {
      lastErr = null;
      return st;
    }

    // Drain any buffered token lifecycle changes emitted before listener attachment.
    try {
      const changes = bridge.pollChanges(lastRevision);
      for (const change of changes) {
        await handleChangeEvent(change);
      }
      if (!activeToken) {
        const cur = bridge.currentToken();
        if (cur?.token) {
          activeToken = cur.token;
          if (cur.revision > lastRevision) {
            lastRevision = cur.revision;
          }
          await broadcastRegister(cur.token);
        }
      }
    } catch (err) {
      lastErr = scrubError(err);
    }

    // Subscribe to future token registrations, rotations, and clears.
    try {
      const stop = await bridge.onTokenChange((event) => {
        void handleChangeEvent(event);
      });
      if (disposed) {
        stop();
      } else {
        stopListener = stop;
      }
    } catch (err) {
      lastErr = scrubError(err);
    }

    return refreshStatus();
  };

  const stop = (): void => {
    disposed = true;
    started = false;
    if (stopListener) {
      stopListener();
      stopListener = null;
    }
  };

  const syncPreferences = async (): Promise<void> => {
    const st = refreshStatus();
    if (st.availability !== "available") return;
    const token = activeToken ?? bridge.currentToken()?.token ?? null;
    if (!token) return;
    activeToken = token;
    await broadcastRegister(token);
  };

  const requestNativeToken = async (): Promise<PushTokenRecordDto | null> => {
    const st = refreshStatus();
    if (st.availability !== "available") {
      // Explicit degradation without treating fcmDisabled as an error.
      lastErr = null;
      return null;
    }
    try {
      const rec = await bridge.registerToken();
      activeToken = rec.token;
      if (rec.revision > lastRevision) {
        lastRevision = rec.revision;
      }
      await broadcastRegister(rec.token);
      refreshStatus();
      return rec;
    } catch (err) {
      lastErr = scrubError(err);
      refreshStatus();
      return null;
    }
  };

  const unregisterAll = async (): Promise<void> => {
    const token = activeToken ?? bridge.currentToken()?.token ?? null;
    activeToken = null;
    if (token) {
      await broadcastUnregister(token);
    }
    try {
      await bridge.unregisterToken();
    } catch {
      // Ignore unavailable bridge on unregister.
    }
    refreshStatus();
  };

  return {
    start,
    stop,
    status: refreshStatus,
    isDegradedLocalOnly: () => currentStatus.availability !== "available",
    syncPreferences,
    requestNativeToken,
    unregisterAll,
    lastError: () => lastErr,
  };
}
