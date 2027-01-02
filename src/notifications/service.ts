/**
 * Cross-platform notification service unifying:
 * - Desktop local notifications (`Notifications.show` / `setBadge`) and optional
 *   system `Tray` icon/menu (Windows never relies on `title` text; Linux tolerates
 *   `bounds: null`).
 * - Mobile APNs/FCM token sync via `PushBridge` (with graceful `fcmDisabled`
 *   degradation to live-connection local notifications).
 * - Web online browser notification degradation (zero native `PushBridge` / `Tray`).
 * - `ERR_ACCESS_DENIED` capture mapped for `PermissionGuidance` (`capability: "notifications"`).
 */
import {
  Notifications,
  platform,
  signal,
  type ImageAsset,
  type NotificationAction,
  type NotificationPermission,
  type NotificationPress,
  type ShowNotificationOptions,
} from "nsh";
import {
  Application,
  isAvailable as desktopAvailable,
  Tray,
  Window,
  type MenuItem,
  type TrayOptions,
} from "nsh/desktop";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type AgentAttentionEventDto,
  type PushBridgeStatusDto,
  type TerminalAttentionEventDto,
} from "lyrel-native";
import appIconAsset from "../../assets/brand/app-icon.png";
import trayColorIcon from "../../assets/brand/tray-color.svg";
import trayColorUnreadIcon from "../../assets/brand/tray-color-unread.svg";
import trayTemplateIcon from "../../assets/brand/tray-template.svg";
import trayTemplateUnreadIcon from "../../assets/brand/tray-template-unread.svg";

/** Static system tray icon assets matching macOS template and Windows/Linux color rules. */
export const TRAY_ICON_ASSETS = {
  template: trayTemplateIcon,
  templateUnread: trayTemplateUnreadIcon,
  color: trayColorIcon,
  colorUnread: trayColorUnreadIcon,
} satisfies Record<string, ImageAsset>;

/** Selects the platform-appropriate tray icon for the current OS and unread count. */
export function resolveTrayIcon(os: string, unread: number): ImageAsset {
  const hasUnread = unread > 0;
  if (os === "macos") {
    return hasUnread ? trayTemplateUnreadIcon : trayTemplateIcon;
  }
  return hasUnread ? trayColorUnreadIcon : trayColorIcon;
}
import {
  isAccessDeniedError,
  parseClientError,
  type StructuredClientError,
} from "../runtime/errors";
import {
  createColdStartDeepLinkGuard,
  type ColdStartDeepLinkGuard,
  type NotificationPressOutcome,
} from "./deep_link_guard";
import {
  DEFAULT_NOTIFICATION_PREFERENCES,
  loadNotificationPreferences,
  normalizeNotificationPreferences,
  saveNotificationPreferences,
  shouldDeliverAttentionNotification,
  type NotificationPreferences,
} from "./preferences";
import {
  createPushTokenSync,
  type PushBridgeAdapter,
  type PushTokenSync,
} from "./push_sync";

/** Handler invoked when a pressed notification carries a matching action ID. */
export type NotificationActionHandler = (press: NotificationPress) => void;

/** Narrow injectable adapter matching `nsh` `Notifications`. */
export interface NotificationsAdapter {
  permission(): Promise<NotificationPermission>;
  requestPermission(): Promise<NotificationPermission>;
  show(options: ShowNotificationOptions): Promise<boolean>;
  close(id: string): Promise<void>;
  closeAll(): Promise<void>;
  setBadge(count: number): Promise<void>;
  onPress(listener: (press: { id: string; action?: string | null }) => void): () => void;
}

/** Narrow injectable adapter matching `nsh/desktop` `Tray`. */
export interface TrayAdapter {
  set(options: TrayOptions | null): void;
}

export interface LocalNotificationInput {
  /** Stable notification ID (ideally a canonical `lyrel://` or `agent:<hostId>:<agentId>` route ID). */
  readonly id: string;
  /** Notification title (replaced with generic text when `hidePreviews` is enabled). */
  readonly title: string;
  /** Optional body preview (stripped when `hidePreviews` is enabled). */
  readonly body?: string;
  /** Optional silent flag. */
  readonly silent?: boolean;
  /** Optional generic redacted title override when `hidePreviews` is enabled. */
  readonly redactedTitle?: string;
  /** Optional notification icon (`string` URL/path or imported `ImageAsset`; stripped when `hidePreviews` is enabled). */
  readonly icon?: string | ImageAsset | null;
  /** Optional quick action buttons (stripped when `hidePreviews` is enabled). */
  readonly actions?: readonly NotificationAction[] | null;
}

/** Focus & visibility context evaluated before surfacing a local desktop/mobile alert. */
export interface AttentionSuppressionContext {
  readonly appVisible?: boolean;
  readonly activeWorkspaceId?: string | null;
  readonly activeAgentId?: string | null;
  readonly activeTerminalId?: string | null;
}

export interface HostAttentionSubscriptionOptions {
  /** Resolves the caller's live visibility and active focus target. */
  readonly getContext?: () => AttentionSuppressionContext;
  /** Optional observer invoked after evaluating an agent attention event. */
  readonly onAgentAttention?: (
    event: AgentAttentionEventDto,
    displayed: boolean,
  ) => Promise<void> | void;
  /** Optional observer invoked after evaluating a terminal attention event. */
  readonly onTerminalAttention?: (
    event: TerminalAttentionEventDto,
    displayed: boolean,
  ) => Promise<void> | void;
}

export interface NotificationPlatformHint {
  readonly desktop: boolean;
  readonly os: string;
}

export interface NotificationServiceOptions {
  /** Optional platform hint override for deterministic multi-platform tests. */
  platform?: NotificationPlatformHint;
  /** Optional override for whether Desktop `Tray` APIs are available. */
  trayAvailable?: boolean;
  /** Optional `Notifications` adapter override. */
  notifications?: NotificationsAdapter;
  /** Optional `Tray` adapter override. */
  tray?: TrayAdapter;
  /** Optional `PushBridge` adapter override. */
  pushBridge?: PushBridgeAdapter;
  /** Optional connected Host ID list override for push token sync. */
  listConnectedHostIds?: () => readonly string[];
  /** Optional push frame sender override for push token sync. */
  sendPushFrame?: (hostId: string, frame: Record<string, unknown>) => Promise<void>;
  /** Optional cold-start deep-link guard override. */
  deepLinkGuard?: ColdStartDeepLinkGuard;
  /** Callback to focus/restore the main Desktop window from `Tray`. */
  onShowMainWindow?: () => void;
  /** Callback to quit the Desktop app from `Tray`. */
  onQuitApp?: () => void;
  /** Optional initial preferences override (defaults to `DEFAULT_NOTIFICATION_PREFERENCES`). */
  initialPreferences?: NotificationPreferences;
  /** Optional persistence toggle (defaults to `true`). */
  persistPreferences?: boolean;
}

export interface NotificationService {
  /** Attaches press listener, queries permission, starts `PushBridge` sync, and applies `Tray`. */
  start(): void;
  /** Detaches listeners, stops push sync, and clears `Tray`. */
  stop(): void;
  /** Hydrates preferences from `Storage` and refreshes `Tray` / push sync. */
  hydrate(): Promise<void>;
  /** Reactive current preferences snapshot. */
  preferences(): NotificationPreferences;
  /** Updates one or more preferences, persists them, refreshes `Tray`, and re-syncs push preferences. */
  updatePreferences(patch: Partial<NotificationPreferences>): Promise<void>;
  /** Updates per-plugin `{ kind: "plugin", pluginId }` notification override. */
  setPluginNotificationEnabled(pluginId: string, enabled: boolean): Promise<void>;
  /** Reactive current permission status. */
  permissionStatus(): NotificationPermission;
  /** Reactive structured `ERR_ACCESS_DENIED` error for `PermissionGuidance`, if any. */
  permissionError(): StructuredClientError | null;
  /** Clears the current `permissionError` banner. */
  clearPermissionError(): void;
  /** `true` when running on Web and browser notification permission is `"denied"`. */
  webPermissionDenied(): boolean;
  /** Reactive `PushBridge` availability status snapshot. */
  pushStatus(): PushBridgeStatusDto;
  /** `true` when remote push is degraded (`fcmDisabled` or non-mobile) to local notifications. */
  isPushDegradedLocalOnly(): boolean;
  /** Requests system/browser notification permission, capturing `ERR_ACCESS_DENIED`. */
  requestPermission(): Promise<NotificationPermission>;
  /** Shows a local notification honoring `enabled`, `hidePreviews`, and platform degradation. */
  showLocalNotification(input: LocalNotificationInput): Promise<boolean>;
  /** Evaluates focus/presence/preferences and shows a local notification for `agent_attention_required`. */
  handleAgentAttention(
    event: AgentAttentionEventDto,
    context?: AttentionSuppressionContext,
  ): Promise<boolean>;
  /** Evaluates focus/presence/preferences and shows a local notification for `terminal_attention_required`. */
  handleTerminalAttention(
    event: TerminalAttentionEventDto,
    context?: AttentionSuppressionContext,
  ): Promise<boolean>;
  /** Subscribes this service to `HostRuntime` agent & terminal attention events. */
  subscribeHostAttention(options?: HostAttentionSubscriptionOptions): () => void;
  /** Reactive unread count reflected in `Notifications.setBadge` and Desktop `Tray`. */
  unreadCount(): number;
  /** Updates unread badge count (`>= 0` integer) and refreshes optional Desktop `Tray`. */
  setUnreadCount(count: number): Promise<void>;
  /** Registers a handler for a notification action `id`; returns an unsubscribe function. */
  registerActionHandler(actionId: string, handler: NotificationActionHandler): () => void;
  /** Routes a notification press ID (and optional action ID) through registered action handlers or `external-protocol-policy` and cold-start guard. */
  handleNotificationPress(
    id: string,
    action?: string | null,
  ): NotificationPressOutcome | "action_handled";
  /** Accesses the underlying cold-start deep-link guard. */
  deepLinkGuard(): ColdStartDeepLinkGuard;
  /** Accesses the underlying push token sync controller. */
  pushSync(): PushTokenSync;
}

const defaultNotificationsAdapter: NotificationsAdapter = {
  permission: () => Notifications.permission(),
  requestPermission: () => Notifications.requestPermission(),
  show: (opts) => Notifications.show(opts),
  close: (id) => Notifications.close(id),
  closeAll: () => Notifications.closeAll(),
  setBadge: (count) => Notifications.setBadge(count),
  onPress: (listener) => Notifications.on("press", listener),
};

const defaultTrayAdapter: TrayAdapter = {
  set: (opts) => Tray.set(opts),
};

function defaultShowMainWindow(): void {
  if (!desktopAvailable) return;
  const win = Window.get("main");
  win?.show();
  win?.focus();
}

function defaultQuitApp(): void {
  if (!desktopAvailable) return;
  Application.quit();
}

function buildTrayTooltip(unread: number): string {
  return unread > 0
    ? t("notifications.tray.tooltipUnread", { count: unread })
    : t("notifications.tray.tooltipIdle");
}

function buildTrayMenu(
  unread: number,
  onShow: () => void,
  onQuit: () => void,
): MenuItem[] {
  const statusLabel =
    unread > 0
      ? t("notifications.tray.menuUnread", { count: unread })
      : t("notifications.tray.menuIdle");
  return [
    { label: statusLabel, disabled: true },
    { type: "separator" },
    { label: t("notifications.tray.menuShow"), onSelect: onShow },
    { type: "separator" },
    { label: t("notifications.tray.menuQuit"), onSelect: onQuit },
  ];
}

function sanitizeNotificationActions(
  actions: readonly NotificationAction[] | null | undefined,
): NotificationAction[] | undefined {
  if (!actions || actions.length === 0) return undefined;
  const sanitized: NotificationAction[] = [];
  for (const action of actions) {
    const id = action.id.trim();
    const label = action.label.trim();
    if (!id || !label) continue;
    sanitized.push({ id, label });
  }
  return sanitized.length > 0 ? sanitized : undefined;
}

function sanitizeNotificationIcon(
  icon: string | ImageAsset | null | undefined,
): string | ImageAsset | undefined {
  if (icon === undefined || icon === null) return undefined;
  if (typeof icon === "string") {
    return icon.trim().length > 0 ? icon : undefined;
  }
  return icon;
}

function buildSafeRedactedTitle(input: LocalNotificationInput): string {
  if (input.redactedTitle && input.redactedTitle.trim()) {
    return input.redactedTitle.trim();
  }
  return t("notifications.redactedTitle");
}

/** Creates a cross-platform [`NotificationService`]. */
export function createNotificationService(
  options: NotificationServiceOptions = {},
): NotificationService {
  const hint: NotificationPlatformHint = options.platform ?? {
    desktop: platform.desktop,
    os: platform.os,
  };
  const isWeb = hint.os === "web";
  const isDesktop = hint.desktop && !isWeb;
  const canUseTray = isDesktop && (options.trayAvailable ?? (options.tray ? true : desktopAvailable));
  const notif = options.notifications ?? defaultNotificationsAdapter;
  const tray = options.tray ?? defaultTrayAdapter;
  const persist = options.persistPreferences !== false;
  const onShowMainWindow = options.onShowMainWindow ?? defaultShowMainWindow;
  const onQuitApp = options.onQuitApp ?? defaultQuitApp;

  const prefsSignal = signal<NotificationPreferences>(
    normalizeNotificationPreferences(options.initialPreferences ?? DEFAULT_NOTIFICATION_PREFERENCES),
  );
  const permissionStatusSignal = signal<NotificationPermission>("default");
  const permissionErrorSignal = signal<StructuredClientError | null>(null);
  const unreadCountSignal = signal(0);

  const deepLinkGuard = options.deepLinkGuard ?? createColdStartDeepLinkGuard();

  const pushSync = createPushTokenSync({
    bridge: options.pushBridge,
    listConnectedHostIds: options.listConnectedHostIds,
    getPreferences: () => prefsSignal(),
    sendFrame: options.sendPushFrame,
  });

  const pushStatusSignal = signal<PushBridgeStatusDto>(
    isWeb
      ? {
          availability: "unavailable",
          provider: "none",
          platform: "web",
          fcmDisabled: false,
          registered: false,
          reason: "Browser online notifications only",
        }
      : pushSync.status(),
  );

  const actionHandlers = new Map<string, NotificationActionHandler>();
  let stopPress: (() => void) | null = null;
  let started = false;
  let trayActive = false;

  const registerActionHandler = (
    actionId: string,
    handler: NotificationActionHandler,
  ): (() => void) => {
    const key = actionId.trim();
    if (!key) {
      return () => {};
    }
    actionHandlers.set(key, handler);
    return () => {
      if (actionHandlers.get(key) === handler) {
        actionHandlers.delete(key);
      }
    };
  };

  const handleNotificationPress = (
    id: string,
    action?: string | null,
  ): NotificationPressOutcome | "action_handled" => {
    const actionId = typeof action === "string" ? action.trim() : "";
    if (actionId) {
      const handler = actionHandlers.get(actionId);
      if (handler) {
        handler({ id, action: actionId });
        return "action_handled";
      }
    }
    return deepLinkGuard.handlePress(id);
  };

  const captureError = (err: unknown): void => {
    if (isAccessDeniedError(err)) {
      const parsed = parseClientError(err);
      permissionStatusSignal.set("denied");
      permissionErrorSignal.set({
        ...parsed,
        code: "ERR_ACCESS_DENIED",
        capability: "notifications",
        permission: parsed.permission ?? "notifications",
      });
    }
  };

  const applyTray = (): void => {
    if (!canUseTray) return;
    if (!prefsSignal().trayEnabled) {
      if (!trayActive) return;
      trayActive = false;
      try {
        tray.set(null);
      } catch {
        // Ignore tray teardown errors in unsupported hosts.
      }
      return;
    }

    const unread = unreadCountSignal();
    // Platform rule: Windows notification area shows icon + tooltip/menu only (never rely on `title`).
    // Platform rule: Linux panels report `bounds: null` on click, which `onShowMainWindow` handles safely.
    const trayOptions: TrayOptions = {
      icon: resolveTrayIcon(hint.os, unread),
      tooltip: buildTrayTooltip(unread),
      menu: buildTrayMenu(unread, onShowMainWindow, onQuitApp),
      onClick: () => {
        onShowMainWindow();
      },
      onMenuOpen: () => {
        try {
          const currentUnread = unreadCountSignal();
          tray.set({
            icon: resolveTrayIcon(hint.os, currentUnread),
            tooltip: buildTrayTooltip(currentUnread),
            menu: buildTrayMenu(currentUnread, onShowMainWindow, onQuitApp),
            onClick: () => onShowMainWindow(),
          });
        } catch {
          // Ignore tray refresh error.
        }
      },
    };
    try {
      tray.set(trayOptions);
      trayActive = true;
    } catch {
      // Ignore tray API errors in headless/restricted desktop environments.
    }
  };

  const refreshPermission = async (): Promise<NotificationPermission> => {
    try {
      const perm = await notif.permission();
      permissionStatusSignal.set(perm);
      return perm;
    } catch (err) {
      captureError(err);
      return permissionStatusSignal();
    }
  };

  const start = (): void => {
    if (started) return;
    started = true;

    try {
      stopPress = notif.onPress(({ id, action }) => {
        handleNotificationPress(id, action);
      });
    } catch (err) {
      captureError(err);
    }

    void refreshPermission();

    if (!isWeb) {
      void pushSync.start().then((st) => {
        pushStatusSignal.set(st);
      });
    }

    if (canUseTray && prefsSignal().trayEnabled) {
      applyTray();
    }
  };

  const stop = (): void => {
    started = false;
    if (stopPress) {
      stopPress();
      stopPress = null;
    }
    if (!isWeb) {
      pushSync.stop();
    }
    if (canUseTray && trayActive) {
      trayActive = false;
      try {
        tray.set(null);
      } catch {
        // Ignore teardown error.
      }
    }
  };

  const hydrate = async (): Promise<void> => {
    if (!persist) return;
    const loaded = await loadNotificationPreferences();
    prefsSignal.set(loaded);
    if (canUseTray) {
      applyTray();
    }
    if (!isWeb) {
      await pushSync.syncPreferences();
    }
  };

  const updatePreferences = async (patch: Partial<NotificationPreferences>): Promise<void> => {
    const prev = prefsSignal();
    const next = normalizeNotificationPreferences({
      ...prev,
      ...patch,
      pluginFilters: patch.pluginFilters ?? prev.pluginFilters,
    });
    prefsSignal.set(next);
    if (persist) {
      await saveNotificationPreferences(next);
    }
    if (canUseTray) {
      applyTray();
    }
    if (!isWeb) {
      await pushSync.syncPreferences();
    }
  };

  const setPluginNotificationEnabled = async (
    pluginId: string,
    enabled: boolean,
  ): Promise<void> => {
    const id = pluginId.trim();
    if (!id) return;
    const prev = prefsSignal();
    await updatePreferences({
      pluginFilters: {
        ...prev.pluginFilters,
        [id]: enabled,
      },
    });
  };

  const requestPermission = async (): Promise<NotificationPermission> => {
    try {
      const perm = await notif.requestPermission();
      permissionStatusSignal.set(perm);
      if (perm === "granted") {
        permissionErrorSignal.set(null);
      }
      return perm;
    } catch (err) {
      captureError(err);
      return permissionStatusSignal();
    }
  };

  const showLocalNotification = async (input: LocalNotificationInput): Promise<boolean> => {
    const prefs = prefsSignal();
    if (!prefs.enabled) return false;
    if (!input.id.trim() || !input.title.trim()) return false;

    const sanitizedIcon = sanitizeNotificationIcon(input.icon);
    const resolvedIcon =
      input.icon === undefined ? (isDesktop ? appIconAsset : undefined) : sanitizedIcon;
    const sanitizedActions = sanitizeNotificationActions(input.actions);

    const payload: ShowNotificationOptions = prefs.hidePreviews
      ? {
          id: input.id,
          title: buildSafeRedactedTitle(input),
          silent: input.silent ?? false,
        }
      : {
          id: input.id,
          title: input.title,
          ...(input.body !== undefined ? { body: input.body } : {}),
          silent: input.silent ?? false,
          ...(resolvedIcon !== undefined ? { icon: resolvedIcon } : {}),
          ...(sanitizedActions !== undefined ? { actions: sanitizedActions } : {}),
        };

    try {
      const ok = await notif.show(payload);
      if (!ok && isWeb) {
        void refreshPermission();
      }
      return ok;
    } catch (err) {
      captureError(err);
      return false;
    }
  };

  const setUnreadCount = async (count: number): Promise<void> => {
    const normalized = Number.isFinite(count) ? Math.max(0, Math.floor(count)) : 0;
    unreadCountSignal.set(normalized);
    if (canUseTray && prefsSignal().trayEnabled) {
      applyTray();
    }
    try {
      await notif.setBadge(normalized);
    } catch (err) {
      captureError(err);
    }
  };

  const isSuppressedByFocus = (
    context: AttentionSuppressionContext | undefined,
    target:
      | { readonly kind: "agent"; readonly agentId: string; readonly workspaceId?: string | null }
      | { readonly kind: "terminal"; readonly terminalId: string; readonly workspaceId?: string | null },
  ): boolean => {
    if (!context || context.appVisible === false) {
      return false;
    }
    if (target.kind === "agent") {
      if (context.activeAgentId) {
        return context.activeAgentId === target.agentId;
      }
      return Boolean(target.workspaceId && context.activeWorkspaceId === target.workspaceId);
    }
    if (context.activeTerminalId) {
      return context.activeTerminalId === target.terminalId;
    }
    return Boolean(target.workspaceId && context.activeWorkspaceId === target.workspaceId);
  };

  const handleAgentAttention = async (
    event: AgentAttentionEventDto,
    context?: AttentionSuppressionContext,
  ): Promise<boolean> => {
    if (!shouldDeliverAttentionNotification(prefsSignal(), { kind: "agent", reason: event.reason })) {
      return false;
    }
    if (
      isSuppressedByFocus(context, {
        kind: "agent",
        agentId: event.agentId,
        workspaceId: event.workspaceId,
      })
    ) {
      return false;
    }
    const reason = event.reason.trim().toLowerCase();
    const defaultBody =
      reason === "permission_request" || reason === "permission" || reason === "needs_input"
        ? t("notifications.permissionRequiredBody")
        : reason === "error" || reason === "failed"
          ? t("notifications.agentErrorBody")
          : t("notifications.agentFinishedBody");
    const routeId = event.workspaceId
      ? `agent:${event.hostId}:${event.agentId}:${event.workspaceId}`
      : `agent:${event.hostId}:${event.agentId}`;
    return showLocalNotification({
      id: routeId,
      title: event.title?.trim() || t("notifications.agentAttentionTitle"),
      body: event.body?.trim() || defaultBody,
      redactedTitle: t("notifications.agentAttentionTitle"),
    });
  };

  const handleTerminalAttention = async (
    event: TerminalAttentionEventDto,
    context?: AttentionSuppressionContext,
  ): Promise<boolean> => {
    if (!shouldDeliverAttentionNotification(prefsSignal(), { kind: "terminal", reason: event.reason })) {
      return false;
    }
    if (
      isSuppressedByFocus(context, {
        kind: "terminal",
        terminalId: event.terminalId,
        workspaceId: event.workspaceId,
      })
    ) {
      return false;
    }
    const reason = event.reason.trim().toLowerCase();
    const defaultBody =
      reason === "finished"
        ? t("notifications.agentFinishedBody")
        : t("notifications.terminalNeedsInputBody");
    const routeId = event.workspaceId
      ? `terminal:${event.hostId}:${event.terminalId}:${event.workspaceId}`
      : `terminal:${event.hostId}:${event.terminalId}`;
    return showLocalNotification({
      id: routeId,
      title: event.title?.trim() || t("notifications.terminalAttentionTitle"),
      body: defaultBody,
      redactedTitle: t("notifications.terminalAttentionTitle"),
    });
  };

  const subscribeHostAttention = (
    subOptions?: HostAttentionSubscriptionOptions,
  ): (() => void) => {
    let active = true;
    let stopAgent: (() => void) | null = null;
    let stopTerminal: (() => void) | null = null;

    if (typeof HostRuntime?.onAgentAttentionRequired === "function") {
      try {
        void HostRuntime.onAgentAttentionRequired((evt) => {
          if (!active) return;
          const ctx = subOptions?.getContext?.();
          void handleAgentAttention(evt, ctx).then((displayed) => {
            if (active) {
              void subOptions?.onAgentAttention?.(evt, displayed);
            }
          });
        }).then((stop) => {
          if (!active) stop();
          else stopAgent = stop;
        }).catch(() => {});
      } catch {
        // Ignore in test environments without an active native pump owner.
      }
    }

    if (typeof HostRuntime?.onTerminalAttentionRequired === "function") {
      try {
        void HostRuntime.onTerminalAttentionRequired((evt) => {
          if (!active) return;
          const ctx = subOptions?.getContext?.();
          void handleTerminalAttention(evt, ctx).then((displayed) => {
            if (active) {
              void subOptions?.onTerminalAttention?.(evt, displayed);
            }
          });
        }).then((stop) => {
          if (!active) stop();
          else stopTerminal = stop;
        }).catch(() => {});
      } catch {
        // Ignore in test environments without an active native pump owner.
      }
    }

    return () => {
      active = false;
      stopAgent?.();
      stopAgent = null;
      stopTerminal?.();
      stopTerminal = null;
    };
  };

  return {
    start,
    stop,
    hydrate,
    preferences: () => prefsSignal(),
    updatePreferences,
    setPluginNotificationEnabled,
    permissionStatus: () => permissionStatusSignal(),
    permissionError: () => permissionErrorSignal(),
    clearPermissionError: () => permissionErrorSignal.set(null),
    webPermissionDenied: () => isWeb && permissionStatusSignal() === "denied",
    pushStatus: () => pushStatusSignal(),
    isPushDegradedLocalOnly: () => isWeb || pushStatusSignal().availability !== "available",
    requestPermission,
    showLocalNotification,
    handleAgentAttention,
    handleTerminalAttention,
    subscribeHostAttention,
    unreadCount: () => unreadCountSignal(),
    setUnreadCount,
    registerActionHandler,
    handleNotificationPress,
    deepLinkGuard: () => deepLinkGuard,
    pushSync: () => pushSync,
  };
}

let sharedAppService: NotificationService | null = null;

/** Returns the shared app-level [`NotificationService`] instance (lazily created). */
export function getAppNotificationService(): NotificationService {
  if (!sharedAppService) {
    sharedAppService = createNotificationService();
  }
  return sharedAppService;
}

/** Replaces the shared app-level [`NotificationService`] instance (used by shell wiring & tests). */
export function setAppNotificationService(service: NotificationService | null): void {
  sharedAppService = service;
}
