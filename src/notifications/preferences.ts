/**
 * Persisted cross-platform notification preferences and Daemon wire serializer.
 */
import { Storage } from "nsh";

export const NOTIFICATION_PREFS_STORAGE_KEY = "lyrel.notifications.prefs.v1";

/** Per-plugin push filter entry matching Daemon `PushSubscriptionFilter`. */
export interface WirePluginPushFilter {
  readonly kind: "plugin";
  readonly pluginId: string;
  readonly enabled: boolean;
}

/** Exact wire schema matching Daemon `PushTokenPreferences`. */
export interface WirePushTokenPreferences {
  readonly enabled: boolean;
  readonly hidePreviews: boolean;
  readonly pluginNotifications: boolean;
  readonly filters: WirePluginPushFilter[];
}

/** Per-event notification preferences matching Paseo `notifications-model.ts`. */
export interface NotificationEventPreferences {
  readonly agentPermission: boolean;
  readonly agentError: boolean;
  readonly agentFinished: boolean;
  readonly terminalNeedsInput: boolean;
  readonly terminalFinished: boolean;
}

export const DEFAULT_NOTIFICATION_EVENTS: NotificationEventPreferences = {
  agentPermission: true,
  agentError: true,
  agentFinished: true,
  terminalNeedsInput: true,
  terminalFinished: true,
};

/** Client-side persisted notification preferences. */
export interface NotificationPreferences {
  readonly enabled: boolean;
  readonly hidePreviews: boolean;
  readonly pluginNotifications: boolean;
  /** Per-plugin overrides keyed by `pluginId`. */
  readonly pluginFilters: Readonly<Record<string, boolean>>;
  /** Per-event toggles for agent & terminal notifications. */
  readonly events: NotificationEventPreferences;
  /** Optional Desktop system `Tray` icon toggle (ignored on Mobile/Web). */
  readonly trayEnabled: boolean;
}

export const DEFAULT_NOTIFICATION_PREFERENCES: NotificationPreferences = {
  enabled: true,
  hidePreviews: false,
  pluginNotifications: true,
  pluginFilters: {},
  events: { ...DEFAULT_NOTIFICATION_EVENTS },
  trayEnabled: false,
};

/** Normalizes untrusted or partial stored JSON into valid [`NotificationPreferences`]. */
export function normalizeNotificationPreferences(raw: unknown): NotificationPreferences {
  if (!raw || typeof raw !== "object") {
    return {
      ...DEFAULT_NOTIFICATION_PREFERENCES,
      pluginFilters: {},
      events: { ...DEFAULT_NOTIFICATION_EVENTS },
    };
  }
  const rec = raw as Record<string, unknown>;
  const pluginFilters: Record<string, boolean> = {};
  if (rec.pluginFilters && typeof rec.pluginFilters === "object") {
    for (const [key, val] of Object.entries(rec.pluginFilters as Record<string, unknown>)) {
      const id = key.trim();
      if (id && typeof val === "boolean") {
        pluginFilters[id] = val;
      }
    }
  }
  const ev = (rec.events && typeof rec.events === "object" ? rec.events : {}) as Record<string, unknown>;
  return {
    enabled: typeof rec.enabled === "boolean" ? rec.enabled : true,
    hidePreviews: typeof rec.hidePreviews === "boolean" ? rec.hidePreviews : false,
    pluginNotifications:
      typeof rec.pluginNotifications === "boolean" ? rec.pluginNotifications : true,
    pluginFilters,
    events: {
      agentPermission: typeof ev.agentPermission === "boolean" ? ev.agentPermission : true,
      agentError: typeof ev.agentError === "boolean" ? ev.agentError : true,
      agentFinished: typeof ev.agentFinished === "boolean" ? ev.agentFinished : true,
      terminalNeedsInput: typeof ev.terminalNeedsInput === "boolean" ? ev.terminalNeedsInput : true,
      terminalFinished: typeof ev.terminalFinished === "boolean" ? ev.terminalFinished : true,
    },
    trayEnabled: typeof rec.trayEnabled === "boolean" ? rec.trayEnabled : false,
  };
}

/** Evaluates whether a daemon attention event should trigger a local notification under `prefs`. */
export function shouldDeliverAttentionNotification(
  prefs: NotificationPreferences,
  event:
    | { readonly kind: "agent"; readonly reason: string }
    | { readonly kind: "terminal"; readonly reason: string },
): boolean {
  if (!prefs.enabled) return false;
  const reason = event.reason.trim().toLowerCase();
  if (event.kind === "agent") {
    if (reason === "permission_request" || reason === "permission" || reason === "needs_input") {
      return prefs.events.agentPermission;
    }
    if (reason === "error" || reason === "failed") {
      return prefs.events.agentError;
    }
    if (reason === "finished" || reason === "done" || reason === "idle") {
      return prefs.events.agentFinished;
    }
    return true;
  }
  if (reason === "finished") {
    return prefs.events.terminalFinished;
  }
  return prefs.events.terminalNeedsInput;
}

/** Converts client preferences to the Daemon `PushTokenPreferences` wire shape. */
export function toWirePushPreferences(prefs: NotificationPreferences): WirePushTokenPreferences {
  const filters: WirePluginPushFilter[] = Object.keys(prefs.pluginFilters)
    .sort()
    .map((pluginId) => ({
      kind: "plugin",
      pluginId,
      enabled: Boolean(prefs.pluginFilters[pluginId]),
    }));

  return {
    enabled: prefs.enabled,
    hidePreviews: prefs.hidePreviews,
    pluginNotifications: prefs.pluginNotifications,
    filters,
  };
}

/** Loads persisted notification preferences from `Storage`, falling back to defaults. */
export async function loadNotificationPreferences(): Promise<NotificationPreferences> {
  try {
    const raw = await Storage.getItem(NOTIFICATION_PREFS_STORAGE_KEY);
    if (!raw) return normalizeNotificationPreferences(null);
    return normalizeNotificationPreferences(JSON.parse(raw));
  } catch {
    return normalizeNotificationPreferences(null);
  }
}

/** Persists notification preferences into `Storage` (best-effort). */
export async function saveNotificationPreferences(prefs: NotificationPreferences): Promise<void> {
  try {
    await Storage.setItem(
      NOTIFICATION_PREFS_STORAGE_KEY,
      JSON.stringify(normalizeNotificationPreferences(prefs)),
    );
  } catch {
    // Non-fatal in constrained storage environments.
  }
}
