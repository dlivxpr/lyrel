/**
 * Zero-`eval` declarative client plugin loader.
 *
 * Security & fault-isolation guarantees:
 * - ZERO `eval`, ZERO `new Function`, ZERO dynamic code evaluation.
 * - Enforces hard `512 KiB` UTF-8 size budget on `clientContributionsJson`.
 * - Rejects prototype-pollution keys (`__proto__`, `constructor`, `prototype`)
 *   with stable code `forbidden_key`.
 * - Verifies `(pluginId, sha256)` via Rust `PluginBundleCache` whenever `sha256`
 *   is declared, rejecting tampered payloads with `bundle_sha256_mismatch`.
 * - Wraps every contribution activation, render, callback, and RPC call in
 *   fault-isolated `try/catch` boundaries that render `PluginErrorCard` and emit
 *   redacted logs (`safePluginErrorText`), never crashing the host shell.
 */
import { Buffer } from "buffer";
import { HostRuntime, PluginBundleCache, type PluginBundleCacheEntryDto } from "lyrel-native";
import type { JSX } from "nsh";
import { LUCIDE_ICONS, type IconName, type StatusPillTone } from "../ui";
import {
  createPluginClientApi,
  deactivatePlugin,
  HOST_EXTENSION_API_VERSION,
  isExtensionApiCompatible,
  registerPluginCleanup,
  type LyrelPluginClientApi,
  type ManagedExtensionStatus,
} from "./extensions_runtime";
import { utf8ByteLength, type PluginCommandContext, type PluginSlashCommandScope, type SerializableAttachmentIcon } from "./deep_slots";
import { activePluginWorkspaceId } from "./frozen_state";
import type { PluginLocaleBundles } from "./i18n";
import type { PluginPanelLocation } from "./slots";
import type { PluginThemeDefinition } from "./themes";
import type { DeclarativePluginSchema } from "./html_frame";
import {
  DeclarativeChatFooterView,
  DeclarativeCodeBlockView,
  DeclarativeComposerItemView,
  DeclarativeMarkdownBadge,
  DeclarativeSidebarEntryView,
  DeclarativeSurfaceView,
  DeclarativeTimelineCardView,
  PluginErrorCard,
  type DeclarativeHtmlFrameConfig,
  type DeclarativeViewAction,
  type DeclarativeViewSpec,
  type PluginRpcBridge,
} from "./ui/PluginDeclarativeViews";
import { safePluginErrorText } from "./ui/plugin_ui_client";

/** Hard UTF-8 byte cap for declarative `clientContributionsJson` (`512 KiB`). */
export const MAX_CLIENT_CONTRIBUTIONS_BYTES = 512 * 1024;

const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);

export interface PluginBundleCacheLike {
  getBase64(pluginId: string, expectedSha256: string): string | null;
  putBase64(
    pluginId: string,
    expectedSha256: string,
    payloadBase64: string,
    apiVersion?: string | null,
  ): PluginBundleCacheEntryDto;
}

export interface ClientContributionRpcClient extends PluginRpcBridge {
  invoke(method: string, input?: unknown): Promise<unknown>;
  subscribe?: (
    method: string,
    input: unknown,
    onEvent: (data: unknown) => void,
  ) => Promise<() => void>;
}

export interface DeclarativeScreenSpec extends DeclarativeViewSpec {
  readonly id: string;
  readonly title: string;
  readonly icon?: string;
}

export interface DeclarativeSidebarItemSpec {
  readonly id: string;
  readonly slot?: "header" | "footer" | "view";
  readonly title: string;
  readonly icon?: string;
  readonly order?: number;
  readonly badge?: string;
  readonly tone?: StatusPillTone;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
  readonly toggleSidebarViewId?: string;
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly rpcSubscribeMethod?: string;
}

export interface DeclarativeSidebarViewSpec extends DeclarativeViewSpec {
  readonly id: string;
  readonly title: string;
  readonly icon?: string;
  readonly order?: number;
}

export interface DeclarativeWorkspaceRowBadgeSpec {
  readonly id: string;
  readonly order?: number;
  readonly label?: string;
  readonly tone?: "default" | "success" | "warning" | "destructive" | "info" | "muted";
  readonly matchLabel?: string;
  readonly matchCwdSubstring?: string;
}

export interface DeclarativePanelSpec extends DeclarativeViewSpec {
  readonly id: string;
  readonly title: string;
  readonly locations: readonly PluginPanelLocation[];
  readonly icon?: string;
  readonly customSvgIcon?: string;
  readonly minWidth?: number;
  readonly identity?: string;
  readonly fileTakeover?: {
    readonly extensions?: readonly string[];
    readonly fileNames?: readonly string[];
  };
}

export interface DeclarativeWorkspaceHeaderMenuItemSpec {
  readonly id: string;
  readonly label: string;
  readonly icon?: string;
  readonly disabled?: boolean;
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
}

export interface DeclarativeWorkspaceHeaderButtonSpec {
  readonly id: string;
  readonly label: string;
  readonly icon?: string;
  readonly order?: number;
  readonly kind?: "action" | "menu" | "popover";
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
  readonly items?: readonly DeclarativeWorkspaceHeaderMenuItemSpec[];
  readonly popover?: DeclarativeViewSpec;
}

export interface DeclarativeComposerHeaderButtonSpec {
  readonly id: string;
  readonly label: string;
  readonly icon?: string;
  readonly order?: number;
  readonly rpcMethod?: string;
  readonly appendText?: string;
}

export interface DeclarativeComposerPillItemSpec {
  readonly id: string;
  readonly pillId?: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: string;
  readonly rpcMethod?: string;
  readonly appendText?: string;
  readonly setOption?: { readonly key: string; readonly value: unknown };
}

export interface DeclarativeComposerPillSpec {
  readonly id: string;
  readonly label: string;
  readonly badge?: string;
  readonly icon?: string;
  readonly order?: number;
  readonly rpcMethod?: string;
  readonly appendText?: string;
  readonly setOption?: { readonly key: string; readonly value: unknown };
  readonly items?: readonly DeclarativeComposerPillItemSpec[];
}

export interface DeclarativeComposerItemSpec {
  readonly id: string;
  readonly label: string;
  readonly text?: string;
  readonly order?: number;
  readonly rpcMethod?: string;
  readonly appendText?: string;
}

export interface DeclarativeChatFooterItemSpec {
  readonly id: string;
  readonly order?: number;
  readonly label: string;
  readonly text?: string;
  readonly tone?: StatusPillTone;
}

export interface DeclarativeCommandSpec {
  readonly id: string;
  readonly label: string;
  readonly group?: string;
  readonly keywords?: readonly string[];
  readonly context?: PluginCommandContext;
  readonly shortcut?: string;
  readonly showInPalette?: boolean;
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
  readonly toggleSidebarViewId?: string;
}

export interface DeclarativeKeybindingSpec {
  readonly id: string;
  readonly commandId: string;
  readonly shortcut: string;
  readonly context?: PluginCommandContext;
}

export interface DeclarativeSlashCommandSpec {
  readonly id: string;
  readonly name: string;
  readonly description: string;
  readonly argumentHint?: string;
  readonly scope: PluginSlashCommandScope | readonly PluginSlashCommandScope[];
  readonly immediate?: boolean;
  readonly rpcMethod?: string;
  readonly argsToCwd?: boolean;
  readonly appendText?: string;
  readonly openPanelId?: string;
}

export interface DeclarativeMarkdownMatcherSpec {
  readonly id: string;
  readonly pattern: string;
  readonly flags?: string;
  readonly label?: string;
  readonly tone?: StatusPillTone;
}

export interface DeclarativeNewWorkspaceItemSpec {
  readonly id: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: string;
  readonly order?: number;
  readonly setTitle?: string;
  readonly setOptions?: Readonly<Record<string, unknown>>;
  readonly setMetadata?: Readonly<Record<string, unknown>>;
  readonly rpcMethod?: string;
}

export interface DeclarativeAttachmentSourceSpec {
  readonly id: string;
  readonly label: string;
  readonly description?: string;
  readonly icon: SerializableAttachmentIcon;
  readonly mimeType?: string;
  readonly rpcMethod?: string;
  readonly staticContent?: string;
}

export interface DeclarativeTimelineRendererSpec {
  readonly id: string;
  readonly kind: string;
  readonly version: number | string;
  readonly title?: string;
}

export interface DeclarativeTimelineTransformerSpec {
  readonly id: string;
  readonly itemTypes: readonly string[];
  readonly order?: number;
  readonly prefixText?: string;
  readonly suffixText?: string;
}

export interface DeclarativeCodeBlockRendererSpec {
  readonly id: string;
  readonly languages: readonly string[];
  readonly title?: string;
  readonly badge?: string;
  readonly order?: number;
}

/** Complete declarative zero-`eval` client contribution schema. */
export interface DeclarativeClientContributions {
  readonly apiVersion?: string;
  readonly i18n?: PluginLocaleBundles;
  readonly themes?: readonly PluginThemeDefinition[];
  readonly screens?: readonly DeclarativeScreenSpec[];
  readonly settingsScreens?: readonly DeclarativeScreenSpec[];
  readonly sidebarHeaderItems?: readonly DeclarativeSidebarItemSpec[];
  readonly sidebarFooterItems?: readonly DeclarativeSidebarItemSpec[];
  readonly sidebarViews?: readonly DeclarativeSidebarViewSpec[];
  readonly sidebarItems?: readonly (DeclarativeSidebarItemSpec & DeclarativeViewSpec)[];
  readonly workspaceRowBadges?: readonly DeclarativeWorkspaceRowBadgeSpec[];
  readonly panels?: readonly DeclarativePanelSpec[];
  readonly workspaceHeaderButtons?: readonly DeclarativeWorkspaceHeaderButtonSpec[];
  readonly composerHeaderButtons?: readonly DeclarativeComposerHeaderButtonSpec[];
  readonly composerPills?: readonly DeclarativeComposerPillSpec[];
  readonly composerPillItems?: readonly DeclarativeComposerPillItemSpec[];
  readonly composerItems?: readonly DeclarativeComposerItemSpec[];
  readonly chatFooterItems?: readonly DeclarativeChatFooterItemSpec[];
  readonly commands?: readonly DeclarativeCommandSpec[];
  readonly actions?: readonly DeclarativeCommandSpec[];
  readonly keybindings?: readonly DeclarativeKeybindingSpec[];
  readonly slashCommands?: readonly DeclarativeSlashCommandSpec[];
  readonly markdownMatchers?: readonly DeclarativeMarkdownMatcherSpec[];
  readonly newWorkspaceItems?: readonly DeclarativeNewWorkspaceItemSpec[];
  readonly attachmentSources?: readonly DeclarativeAttachmentSourceSpec[];
  readonly timelineRenderers?: readonly DeclarativeTimelineRendererSpec[];
  readonly timelineTransformers?: readonly DeclarativeTimelineTransformerSpec[];
  readonly codeBlockRenderers?: readonly DeclarativeCodeBlockRendererSpec[];
}

export type ParseClientContributionsResult =
  | {
      readonly ok: true;
      readonly contributions: DeclarativeClientContributions;
      readonly sha256Verified: boolean;
    }
  | {
      readonly ok: false;
      readonly code: string;
      readonly message: string;
    };

function hasForbiddenKeys(value: unknown, seen = new WeakSet<object>()): boolean {
  if (value === null || typeof value !== "object") return false;
  const obj = value as object;
  if (seen.has(obj)) return false;
  seen.add(obj);
  if (Array.isArray(obj)) {
    return obj.some((item) => hasForbiddenKeys(item, seen));
  }
  for (const key of Object.keys(obj)) {
    if (FORBIDDEN_KEYS.has(key)) return true;
    if (hasForbiddenKeys((obj as Record<string, unknown>)[key], seen)) return true;
  }
  return false;
}

function resolveIconName(raw: string | undefined): IconName | undefined {
  if (!raw) return undefined;
  const clean = raw.trim();
  if (Object.prototype.hasOwnProperty.call(LUCIDE_ICONS, clean)) {
    return clean as IconName;
  }
  return "sparkles";
}

function extractErrorCode(err: unknown, fallback: string): string {
  const text = err instanceof Error ? err.message : String(err);
  if (text.includes("bundle_sha256_mismatch")) return "bundle_sha256_mismatch";
  const prefixMatch = text.match(/^([a-z0-9_]+):/);
  return prefixMatch ? prefixMatch[1] : fallback;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

/**
 * Safely parses `clientContributionsJson`, enforcing:
 * - UTF-8 size limit (`<= 512 KiB`)
 * - Prototype-pollution protection (`__proto__`, `constructor`, `prototype`)
 * - Optional `(pluginId, sha256)` verification via `PluginBundleCache`
 */
export function parseClientContributionsJson(
  rawJson: string | null | undefined,
  options?: {
    pluginId?: string;
    expectedSha256?: string | null;
    apiVersion?: string | null;
    bundleCache?: PluginBundleCacheLike;
  },
): ParseClientContributionsResult {
  const cache = options?.bundleCache ?? PluginBundleCache;
  const pluginId = options?.pluginId?.trim() ?? "";
  const sha = options?.expectedSha256?.trim().toLowerCase() || null;

  let text = typeof rawJson === "string" ? rawJson : "";
  let sha256Verified = false;

  if (sha) {
    if (!pluginId) {
      return {
        ok: false,
        code: "invalid_plugin_id",
        message: "pluginId is required when verifying client bundle sha256.",
      };
    }
    try {
      const cachedBase64 = cache.getBase64(pluginId, sha);
      if (cachedBase64 !== null) {
        if (!text) {
          text = Buffer.from(cachedBase64, "base64").toString("utf8");
        }
        sha256Verified = true;
      } else {
        if (!text.trim()) {
          return {
            ok: false,
            code: "missing_client_contributions",
            message: `No client contributions payload available for "${pluginId}".`,
          };
        }
        if (utf8ByteLength(text) > MAX_CLIENT_CONTRIBUTIONS_BYTES) {
          return {
            ok: false,
            code: "oversized_contributions",
            message: `Client contributions exceed ${MAX_CLIENT_CONTRIBUTIONS_BYTES} UTF-8 bytes.`,
          };
        }
        const b64 = Buffer.from(text, "utf8").toString("base64");
        cache.putBase64(pluginId, sha, b64, options?.apiVersion ?? null);
        sha256Verified = true;
      }
    } catch (err) {
      return {
        ok: false,
        code: extractErrorCode(err, "bundle_sha256_mismatch"),
        message: safePluginErrorText(err),
      };
    }
  }

  if (!text.trim()) {
    return {
      ok: true,
      contributions: {},
      sha256Verified,
    };
  }

  if (utf8ByteLength(text) > MAX_CLIENT_CONTRIBUTIONS_BYTES) {
    return {
      ok: false,
      code: "oversized_contributions",
      message: `Client contributions exceed ${MAX_CLIENT_CONTRIBUTIONS_BYTES} UTF-8 bytes.`,
    };
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (err) {
    return {
      ok: false,
      code: "invalid_contributions_json",
      message: `Failed to parse client contributions JSON: ${safePluginErrorText(err)}`,
    };
  }

  if (!isPlainObject(parsed)) {
    return {
      ok: false,
      code: "invalid_contributions_shape",
      message: "Client contributions root must be a plain JSON object.",
    };
  }

  if (hasForbiddenKeys(parsed)) {
    return {
      ok: false,
      code: "forbidden_key",
      message: "Client contributions contain forbidden prototype keys.",
    };
  }

  return {
    ok: true,
    contributions: parsed as DeclarativeClientContributions,
    sha256Verified,
  };
}

/**
 * Creates a host-bound RPC & subscription bridge using `HostRuntime.getApi(hostId)`.
 * Tracks every opened subscription and cleans up both subscriptions and the `HostApi`
 * handle when `disposeAll()` runs (e.g. on plugin disable/reload/remove).
 */
export function createHostPluginRpcClient(
  hostId: string,
  pluginId: string,
): ClientContributionRpcClient & { readonly activeSubscriptionCount: () => number; disposeAll(): void } {
  const activeSubs = new Map<string, () => void>();
  let apiHandle: ReturnType<typeof HostRuntime.getApi> | null = null;
  let disposed = false;

  const ensureApi = () => {
    if (disposed) {
      throw new Error(`Plugin "${pluginId}" RPC client has been disposed.`);
    }
    if (!apiHandle) {
      apiHandle = HostRuntime.getApi(hostId);
    }
    return apiHandle;
  };

  return {
    activeSubscriptionCount: () => activeSubs.size,
    async invoke(method: string, input?: unknown): Promise<unknown> {
      const api = ensureApi();
      const inputJson = input === undefined ? null : JSON.stringify(input);
      const res = await api.invokePluginRpc({
        pluginId,
        method,
        inputJson,
      });
      if (res.error) {
        throw new Error(`${res.error.code}: ${res.error.message}`);
      }
      if (!res.resultJson) return null;
      return JSON.parse(res.resultJson) as unknown;
    },
    async subscribe(
      method: string,
      input: unknown,
      onEvent: (data: unknown) => void,
    ): Promise<() => void> {
      const api = ensureApi();
      const inputJson = input === undefined ? null : JSON.stringify(input);
      const res = await api.subscribePluginRpc({
        pluginId,
        method,
        inputJson,
      });
      if (!res.ok || !res.subscriptionId) {
        const msg = res.error ? `${res.error.code}: ${res.error.message}` : "subscribe_rejected";
        throw new Error(msg);
      }
      const subId = res.subscriptionId;
      let stopped = false;
      const stopEvent = api.onPluginRpcEvent((evt) => {
        if (stopped || evt.subscriptionId !== subId) return;
        if (!evt.dataJson) return;
        try {
          onEvent(JSON.parse(evt.dataJson) as unknown);
        } catch {
          // Isolate malformed event JSON.
        }
      });
      const stopClosed = api.onPluginRpcClosed((evt) => {
        if (evt.subscriptionId === subId) {
          teardown();
        }
      });
      const teardown = () => {
        if (stopped) return;
        stopped = true;
        activeSubs.delete(subId);
        try {
          stopEvent();
        } catch {
          // Ignore teardown failure.
        }
        try {
          stopClosed();
        } catch {
          // Ignore teardown failure.
        }
        try {
          api.unsubscribePluginRpc(subId);
        } catch {
          // Ignore teardown failure.
        }
      };
      activeSubs.set(subId, teardown);
      return teardown;
    },
    disposeAll(): void {
      disposed = true;
      for (const stop of [...activeSubs.values()]) {
        try {
          stop();
        } catch {
          // Ignore teardown errors.
        }
      }
      activeSubs.clear();
      if (apiHandle) {
        try {
          apiHandle.dispose();
        } catch {
          // Ignore dispose errors.
        }
        apiHandle = null;
      }
    },
  };
}

export interface LoadDeclarativePluginInput {
  readonly pluginId: string;
  readonly version: string;
  readonly apiVersion?: string | null;
  readonly hostApiVersion?: string;
  readonly clientContributionsJson?: string | null;
  readonly expectedSha256?: string | null;
  readonly rpc?: ClientContributionRpcClient;
  readonly onOpenScreen?: (screenId: string, params?: Record<string, string>) => void;
  readonly onOpenPanel?: (panelId: string, params?: Record<string, unknown>) => void;
  readonly onErrorLog?: (pluginId: string, message: string) => void;
  readonly bundleCache?: PluginBundleCacheLike;
}

export interface LoadDeclarativePluginResult {
  readonly ok: boolean;
  readonly status: ManagedExtensionStatus;
  readonly sha256Verified: boolean;
  readonly registeredCount: number;
}

function logRedactedPluginError(
  pluginId: string,
  context: string,
  err: unknown,
  onErrorLog?: (pluginId: string, message: string) => void,
): string {
  const safe = safePluginErrorText(err);
  const formatted = `[plugin:${pluginId}] ${context}: ${safe}`;
  if (onErrorLog) {
    try {
      onErrorLog(pluginId, formatted);
    } catch {
      // Ignore logger errors.
    }
  } else {
    console.warn(formatted);
  }
  return safe;
}

function wrapRenderFault<T>(
  pluginId: string,
  label: string,
  fn: () => T,
  onErrorLog?: (pluginId: string, message: string) => void,
): T | JSX.Element {
  try {
    return fn();
  } catch (err) {
    const safe = logRedactedPluginError(pluginId, label, err, onErrorLog);
    return PluginErrorCard({
      pluginId,
      title: label,
      code: "render_error",
      error: safe,
    });
  }
}

function makeFallbackRpc(pluginId: string): ClientContributionRpcClient {
  return {
    async invoke(method: string): Promise<unknown> {
      throw new Error(`No host RPC bridge bound for "${pluginId}" (${method}).`);
    },
  };
}

/**
 * Loads, verifies, and registers declarative client contributions via
 * `createPluginClientApi(pluginId)` with zero `eval` / `new Function`.
 *
 * Cleans up any previous registration for `pluginId` first so reloads are atomic.
 */
export function loadDeclarativeClientPlugin(
  input: LoadDeclarativePluginInput,
): LoadDeclarativePluginResult {
  const pluginId = input.pluginId.trim();
  const hostApi = input.hostApiVersion ?? HOST_EXTENSION_API_VERSION;

  if (!pluginId) {
    return {
      ok: false,
      sha256Verified: false,
      registeredCount: 0,
      status: {
        id: "",
        version: input.version,
        api: input.apiVersion ?? hostApi,
        state: "failed",
        rolledBack: false,
        errorCode: "invalid_plugin_id",
        errorMessage: "Plugin ID is required.",
      },
    };
  }

  // Always clear prior client slots/subscriptions for this plugin before loading new version.
  deactivatePlugin(pluginId);

  const parsed = parseClientContributionsJson(input.clientContributionsJson, {
    pluginId,
    expectedSha256: input.expectedSha256,
    apiVersion: input.apiVersion,
    bundleCache: input.bundleCache,
  });

  if (!parsed.ok) {
    const safeMsg = logRedactedPluginError(pluginId, parsed.code, parsed.message, input.onErrorLog);
    return {
      ok: false,
      sha256Verified: false,
      registeredCount: 0,
      status: {
        id: pluginId,
        version: input.version,
        api: input.apiVersion ?? hostApi,
        state: "failed",
        rolledBack: false,
        errorCode: parsed.code,
        errorMessage: safeMsg,
      },
    };
  }

  const contributions = parsed.contributions;
  const declaredApi = (input.apiVersion ?? contributions.apiVersion ?? hostApi).trim();

  if (!isExtensionApiCompatible(declaredApi, hostApi)) {
    const msg = `Plugin "${pluginId}" targets API ${declaredApi} (host supports ${hostApi}).`;
    logRedactedPluginError(pluginId, "extension_api_incompatible", msg, input.onErrorLog);
    return {
      ok: false,
      sha256Verified: parsed.sha256Verified,
      registeredCount: 0,
      status: {
        id: pluginId,
        version: input.version,
        api: declaredApi,
        state: "incompatible",
        rolledBack: false,
        errorCode: "extension_api_incompatible",
        errorMessage: msg,
      },
    };
  }

  const baseRpc = input.rpc ?? makeFallbackRpc(pluginId);
  const trackedUnsubs = new Set<() => void>();
  const faultIsolatedRpc: ClientContributionRpcClient = {
    async invoke(method: string, payload?: unknown): Promise<unknown> {
      try {
        return await baseRpc.invoke(method, payload);
      } catch (err) {
        const safe = logRedactedPluginError(pluginId, `rpc:${method}`, err, input.onErrorLog);
        throw new Error(safe);
      }
    },
    subscribe: baseRpc.subscribe
      ? async (method: string, payload: unknown, onEvent: (data: unknown) => void) => {
          try {
            const unsub = await baseRpc.subscribe!(method, payload, (data) => {
              try {
                onEvent(data);
              } catch (err) {
                logRedactedPluginError(pluginId, `rpc_event:${method}`, err, input.onErrorLog);
              }
            });
            const wrapped = () => {
              trackedUnsubs.delete(wrapped);
              unsub();
            };
            trackedUnsubs.add(wrapped);
            return wrapped;
          } catch (err) {
            const safe = logRedactedPluginError(pluginId, `subscribe:${method}`, err, input.onErrorLog);
            throw new Error(safe);
          }
        }
      : undefined,
  };

  registerPluginCleanup(pluginId, () => {
    for (const unsub of [...trackedUnsubs]) {
      try {
        unsub();
      } catch {
        // Ignore teardown failures.
      }
    }
    trackedUnsubs.clear();
    if ("disposeAll" in baseRpc && typeof (baseRpc as { disposeAll?: () => void }).disposeAll === "function") {
      try {
        (baseRpc as { disposeAll: () => void }).disposeAll();
      } catch {
        // Ignore RPC bridge dispose errors.
      }
    }
  });

  const api = createPluginClientApi(pluginId, declaredApi);
  let registeredCount = 0;

  try {
    registeredCount = registerAllContributions(api, contributions, faultIsolatedRpc, input);
    return {
      ok: true,
      sha256Verified: parsed.sha256Verified,
      registeredCount,
      status: {
        id: pluginId,
        version: input.version,
        api: declaredApi,
        state: "running",
        rolledBack: false,
        errorCode: null,
        errorMessage: null,
      },
    };
  } catch (err) {
    deactivatePlugin(pluginId);
    const safeMsg = logRedactedPluginError(pluginId, "activation_failed", err, input.onErrorLog);
    return {
      ok: false,
      sha256Verified: parsed.sha256Verified,
      registeredCount: 0,
      status: {
        id: pluginId,
        version: input.version,
        api: declaredApi,
        state: "failed",
        rolledBack: false,
        errorCode: "extension_activate_failed",
        errorMessage: safeMsg,
      },
    };
  }
}

function registerAllContributions(
  api: LyrelPluginClientApi,
  c: DeclarativeClientContributions,
  rpc: ClientContributionRpcClient,
  input: LoadDeclarativePluginInput,
): number {
  const pluginId = api.pluginId;
  let count = 0;

  const resolveActiveWorkspaceCwd = (opts?: {
    hostId?: string | null;
    workspaceId?: string | null;
  }): string | undefined => {
    try {
      const snap = api.getSnapshot();
      const targetWsId = opts?.workspaceId?.trim();
      if (targetWsId) {
        const byId = snap.workspaces.find((w) => w.workspaceId === targetWsId);
        if (byId?.cwd) return byId.cwd;
      }
      const targetHostId = opts?.hostId?.trim() || snap.activeHostId;
      const activeWsId = activePluginWorkspaceId();
      if (activeWsId) {
        const byActiveId = snap.workspaces.find(
          (w) =>
            w.workspaceId === activeWsId &&
            (!targetHostId || w.hostId === targetHostId),
        );
        if (byActiveId?.cwd) return byActiveId.cwd;
      }
      if (targetHostId) {
        const byHost = snap.workspaces.find((w) => w.hostId === targetHostId && w.cwd);
        if (byHost?.cwd) return byHost.cwd;
      }
      return snap.workspaces.find((w) => w.cwd)?.cwd;
    } catch {
      return undefined;
    }
  };

  const withWorkspaceCwd = (
    rawInput: unknown,
    opts?: { hostId?: string | null; workspaceId?: string | null },
  ): unknown => {
    const cwd = resolveActiveWorkspaceCwd(opts);
    if (rawInput === undefined || rawInput === null) {
      return cwd ? { cwd } : undefined;
    }
    if (!isPlainObject(rawInput)) {
      return rawInput;
    }
    if (typeof rawInput.cwd === "string" && rawInput.cwd.trim().length > 0) {
      return rawInput;
    }
    return cwd ? { ...rawInput, cwd } : rawInput;
  };

  const runAction = async (opts: {
    rpcMethod?: string;
    rpcInput?: unknown;
    openScreenId?: string;
    openPanelId?: string;
    toggleSidebarViewId?: string;
    contextName: string;
  }) => {
    try {
      if (opts.openScreenId) {
        input.onOpenScreen?.(opts.openScreenId);
      }
      if (opts.openPanelId) {
        input.onOpenPanel?.(opts.openPanelId);
      }
      if (opts.toggleSidebarViewId) {
        api.sidebarView.toggle(opts.toggleSidebarViewId);
      }
      if (opts.rpcMethod) {
        await rpc.invoke(opts.rpcMethod, withWorkspaceCwd(opts.rpcInput));
      }
    } catch (err) {
      logRedactedPluginError(pluginId, opts.contextName, err, input.onErrorLog);
    }
  };

  if (c.i18n && isPlainObject(c.i18n)) {
    api.i18n.register(c.i18n);
    count += 1;
  }

  for (const theme of c.themes ?? []) {
    api.theme.register(theme);
    count += 1;
  }

  for (const screen of c.screens ?? []) {
    api.slots.registerScreen({
      id: screen.id,
      title: screen.title,
      icon: resolveIconName(screen.icon),
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `screen:${screen.id}`,
          () =>
            DeclarativeSurfaceView({
              pluginId,
              spec: screen,
              rpc,
              contextData: { hostId: ctx.hostId, params: ctx.params },
              onLogError: (msg) => logRedactedPluginError(pluginId, `screen:${screen.id}`, msg, input.onErrorLog),
              testID: `plugin-screen-${pluginId}-${screen.id}`,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const screen of c.settingsScreens ?? []) {
    api.slots.registerSettingsScreen({
      id: screen.id,
      title: screen.title,
      icon: resolveIconName(screen.icon),
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `settings:${screen.id}`,
          () =>
            DeclarativeSurfaceView({
              pluginId,
              spec: screen,
              rpc,
              contextData: { hostId: ctx.hostId, params: ctx.params },
              onLogError: (msg) => logRedactedPluginError(pluginId, `settings:${screen.id}`, msg, input.onErrorLog),
              testID: `plugin-settings-screen-${pluginId}-${screen.id}`,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  const allSidebarHeaderItems = [
    ...(c.sidebarHeaderItems ?? []),
    ...(c.sidebarItems ?? []).filter((s) => s.slot === "header"),
  ];
  const allSidebarFooterItems = [
    ...(c.sidebarFooterItems ?? []),
    ...(c.sidebarItems ?? []).filter((s) => s.slot === "footer"),
  ];
  const allSidebarViews: readonly DeclarativeSidebarViewSpec[] = [
    ...(c.sidebarViews ?? []),
    ...(c.sidebarItems ?? []).filter((s) => s.slot === "view"),
  ];

  for (const item of allSidebarHeaderItems) {
    api.slots.registerSidebarHeaderItem({
      id: item.id,
      title: item.title,
      icon: resolveIconName(item.icon),
      order: item.order,
      render: () =>
        wrapRenderFault(
          pluginId,
          `sidebarHeader:${item.id}`,
          () =>
            DeclarativeSidebarEntryView({
              pluginId,
              entryId: item.id,
              label: item.title,
              badge: item.badge,
              tone: item.tone,
              icon: resolveIconName(item.icon),
              rpc,
              rpcMethod: item.rpcMethod,
              rpcInput: item.rpcInput,
              rpcSubscribeMethod: item.rpcSubscribeMethod,
              onPress:
                item.openScreenId || item.openPanelId || item.toggleSidebarViewId || item.rpcMethod
                  ? () =>
                      void runAction({
                        openScreenId: item.openScreenId,
                        openPanelId: item.openPanelId,
                        toggleSidebarViewId: item.toggleSidebarViewId,
                        rpcMethod: item.rpcMethod,
                        rpcInput: item.rpcInput,
                        contextName: `sidebarHeader:${item.id}`,
                      })
                  : undefined,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const item of allSidebarFooterItems) {
    api.slots.registerSidebarFooterItem({
      id: item.id,
      title: item.title,
      icon: resolveIconName(item.icon),
      order: item.order,
      render: () =>
        wrapRenderFault(
          pluginId,
          `sidebarFooter:${item.id}`,
          () =>
            DeclarativeSidebarEntryView({
              pluginId,
              entryId: item.id,
              label: item.title,
              badge: item.badge,
              tone: item.tone,
              icon: resolveIconName(item.icon),
              rpc,
              rpcMethod: item.rpcMethod,
              rpcInput: item.rpcInput,
              rpcSubscribeMethod: item.rpcSubscribeMethod,
              onPress:
                item.openScreenId || item.openPanelId || item.toggleSidebarViewId || item.rpcMethod
                  ? () =>
                      void runAction({
                        openScreenId: item.openScreenId,
                        openPanelId: item.openPanelId,
                        toggleSidebarViewId: item.toggleSidebarViewId,
                        rpcMethod: item.rpcMethod,
                        rpcInput: item.rpcInput,
                        contextName: `sidebarFooter:${item.id}`,
                      })
                  : undefined,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const view of allSidebarViews) {
    api.slots.registerSidebarView({
      id: view.id,
      title: view.title,
      icon: resolveIconName(view.icon),
      order: view.order,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `sidebarView:${view.id}`,
          () =>
            DeclarativeSurfaceView({
              pluginId,
              spec: view,
              rpc,
              contextData: { hostIds: ctx.hostIds, activeHostId: ctx.activeHostId },
              onLogError: (msg) => logRedactedPluginError(pluginId, `sidebarView:${view.id}`, msg, input.onErrorLog),
              testID: `plugin-sidebar-view-${pluginId}-${view.id}`,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const badge of c.workspaceRowBadges ?? []) {
    api.slots.registerWorkspaceRowBadge({
      id: badge.id,
      order: badge.order,
      resolve: (ctx) => {
        try {
          if (badge.matchLabel && !ctx.labels.includes(badge.matchLabel)) {
            return null;
          }
          if (badge.matchCwdSubstring && !ctx.cwd.includes(badge.matchCwdSubstring)) {
            return null;
          }
          const label = badge.label?.trim();
          if (!label) return null;
          return { label, tone: badge.tone ?? "info" };
        } catch (err) {
          logRedactedPluginError(pluginId, `workspaceRowBadge:${badge.id}`, err, input.onErrorLog);
          return null;
        }
      },
    });
    count += 1;
  }

  for (const panel of c.panels ?? []) {
    api.slots.registerPanel({
      id: panel.id,
      title: panel.title,
      locations: panel.locations,
      icon: resolveIconName(panel.icon),
      customSvgIcon: panel.customSvgIcon,
      minWidth: panel.minWidth,
      identity: panel.identity,
      fileTakeover: panel.fileTakeover,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `panel:${panel.id}`,
          () => {
            const explicitPanelCwd =
              (typeof ctx.params.args === "string" && ctx.params.args.trim()) ||
              (typeof ctx.params.cwd === "string" && ctx.params.cwd.trim()) ||
              resolveActiveWorkspaceCwd({ hostId: ctx.hostId });
            return DeclarativeSurfaceView({
              pluginId,
              spec: panel,
              rpc,
              contextData: {
                hostId: ctx.hostId,
                params: ctx.params,
                filePath: ctx.filePath,
                tabId: ctx.tab.tabId,
                ...(explicitPanelCwd ? { cwd: explicitPanelCwd } : {}),
              },
              onLogError: (msg) => logRedactedPluginError(pluginId, `panel:${panel.id}`, msg, input.onErrorLog),
              testID: `plugin-panel-${pluginId}-${panel.id}`,
            });
          },
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const btn of c.workspaceHeaderButtons ?? []) {
    api.slots.registerWorkspaceHeaderButton({
      id: btn.id,
      label: btn.label,
      icon: resolveIconName(btn.icon),
      order: btn.order,
      kind: btn.kind,
      items: btn.items?.map((item) => ({
        id: item.id,
        label: item.label,
        icon: resolveIconName(item.icon),
        disabled: item.disabled,
        onSelect: (ctx) =>
          runAction({
            rpcMethod: item.rpcMethod,
            rpcInput: item.rpcInput ?? ctx,
            openScreenId: item.openScreenId,
            openPanelId: item.openPanelId,
            contextName: `workspaceHeaderMenu:${btn.id}:${item.id}`,
          }),
      })),
      onPress:
        btn.rpcMethod || btn.openScreenId || btn.openPanelId
          ? (ctx) =>
              runAction({
                rpcMethod: btn.rpcMethod,
                rpcInput: btn.rpcInput ?? ctx,
                openScreenId: btn.openScreenId,
                openPanelId: btn.openPanelId,
                contextName: `workspaceHeaderButton:${btn.id}`,
              })
          : undefined,
      renderPopover: btn.popover
        ? (ctx) =>
            wrapRenderFault(
              pluginId,
              `workspaceHeaderPopover:${btn.id}`,
              () =>
                DeclarativeSurfaceView({
                  pluginId,
                  spec: btn.popover!,
                  rpc,
                  contextData: { hostId: ctx.hostId, workspaceId: ctx.workspaceId },
                  onLogError: (msg) =>
                    logRedactedPluginError(pluginId, `workspaceHeaderPopover:${btn.id}`, msg, input.onErrorLog),
                }),
              input.onErrorLog,
            )
        : undefined,
    });
    count += 1;
  }

  for (const btn of c.composerHeaderButtons ?? []) {
    api.slots.registerComposerHeaderButton({
      id: btn.id,
      label: btn.label,
      icon: resolveIconName(btn.icon),
      order: btn.order,
      onPress: async (draft) => {
        try {
          if (btn.appendText) draft.appendText(btn.appendText);
          if (btn.rpcMethod) {
            await rpc.invoke(btn.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `composerHeaderButton:${btn.id}`, err, input.onErrorLog);
        }
      },
    });
    count += 1;
  }

  for (const pill of c.composerPills ?? []) {
    api.slots.registerComposerPill({
      id: pill.id,
      label: pill.label,
      badge: pill.badge,
      icon: resolveIconName(pill.icon),
      order: pill.order,
      items: pill.items?.map((item) => ({
        id: item.id,
        label: item.label,
        description: item.description,
        icon: resolveIconName(item.icon),
        onSelect: async (draft) => {
          try {
            if (item.appendText) draft.appendText(item.appendText);
            if (item.setOption) draft.setOption(item.setOption.key, item.setOption.value);
            if (item.rpcMethod) {
              await rpc.invoke(item.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
            }
          } catch (err) {
            logRedactedPluginError(pluginId, `composerPillItem:${pill.id}:${item.id}`, err, input.onErrorLog);
          }
        },
      })),
      onPress:
        pill.rpcMethod || pill.appendText || pill.setOption
          ? async (draft) => {
              try {
                if (pill.appendText) draft.appendText(pill.appendText);
                if (pill.setOption) draft.setOption(pill.setOption.key, pill.setOption.value);
                if (pill.rpcMethod) {
                  await rpc.invoke(pill.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
                }
              } catch (err) {
                logRedactedPluginError(pluginId, `composerPill:${pill.id}`, err, input.onErrorLog);
              }
            }
          : undefined,
    });
    count += 1;
  }

  for (const pillItem of c.composerPillItems ?? []) {
    if (!pillItem.pillId) continue;
    api.slots.registerComposerPillItem({
      id: pillItem.id,
      pillId: pillItem.pillId,
      label: pillItem.label,
      description: pillItem.description,
      icon: resolveIconName(pillItem.icon),
      onSelect: async (draft) => {
        try {
          if (pillItem.appendText) draft.appendText(pillItem.appendText);
          if (pillItem.setOption) draft.setOption(pillItem.setOption.key, pillItem.setOption.value);
          if (pillItem.rpcMethod) {
            await rpc.invoke(pillItem.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `composerPillItem:${pillItem.id}`, err, input.onErrorLog);
        }
      },
    });
    count += 1;
  }

  for (const item of c.composerItems ?? []) {
    api.slots.registerComposerItem({
      id: item.id,
      label: item.label,
      order: item.order,
      render: (draft) =>
        wrapRenderFault(
          pluginId,
          `composerItem:${item.id}`,
          () =>
            DeclarativeComposerItemView({
              pluginId,
              itemId: item.id,
              label: item.label,
              text: item.text,
              onPress:
                item.appendText || item.rpcMethod
                  ? () => {
                      try {
                        if (item.appendText) draft.appendText(item.appendText);
                        if (item.rpcMethod) {
                          void rpc.invoke(item.rpcMethod, withWorkspaceCwd({ text: draft.getText() })).catch((err) => {
                            logRedactedPluginError(pluginId, `composerItem:${item.id}`, err, input.onErrorLog);
                          });
                        }
                      } catch (err) {
                        logRedactedPluginError(pluginId, `composerItem:${item.id}`, err, input.onErrorLog);
                      }
                    }
                  : undefined,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const item of c.chatFooterItems ?? []) {
    api.slots.registerChatFooterItem({
      id: item.id,
      order: item.order,
      render: () =>
        wrapRenderFault(
          pluginId,
          `chatFooter:${item.id}`,
          () =>
            DeclarativeChatFooterView({
              pluginId,
              itemId: item.id,
              label: item.label,
              text: item.text,
              tone: item.tone,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const cmd of c.commands ?? []) {
    api.slots.registerCommand({
      id: cmd.id,
      label: cmd.label,
      group: cmd.group,
      keywords: cmd.keywords,
      context: cmd.context,
      shortcut: cmd.shortcut,
      showInPalette: cmd.showInPalette,
      run: (payload) =>
        runAction({
          rpcMethod: cmd.rpcMethod,
          rpcInput: cmd.rpcInput ?? payload,
          openScreenId: cmd.openScreenId,
          openPanelId: cmd.openPanelId,
          toggleSidebarViewId: cmd.toggleSidebarViewId,
          contextName: `command:${cmd.id}`,
        }),
    });
    count += 1;
  }

  for (const act of c.actions ?? []) {
    api.slots.registerAction({
      id: act.id,
      label: act.label,
      group: act.group,
      keywords: act.keywords,
      context: act.context,
      shortcut: act.shortcut,
      showInPalette: act.showInPalette,
      run: (payload) =>
        runAction({
          rpcMethod: act.rpcMethod,
          rpcInput: act.rpcInput ?? payload,
          openScreenId: act.openScreenId,
          openPanelId: act.openPanelId,
          toggleSidebarViewId: act.toggleSidebarViewId,
          contextName: `action:${act.id}`,
        }),
    });
    count += 1;
  }

  for (const kb of c.keybindings ?? []) {
    api.slots.registerKeybinding({
      id: kb.id,
      commandId: kb.commandId,
      shortcut: kb.shortcut,
      context: kb.context,
    });
    count += 1;
  }

  for (const slash of c.slashCommands ?? []) {
    api.slots.registerSlashCommand({
      id: slash.id,
      name: slash.name,
      description: slash.description,
      argumentHint: slash.argumentHint,
      scope: slash.scope,
      immediate: slash.immediate,
      run: async (ctx) => {
        try {
          if (slash.appendText) {
            ctx.draft.appendText(slash.appendText);
          }
          if (slash.openPanelId) {
            input.onOpenPanel?.(slash.openPanelId, { args: ctx.args });
          }
          if (slash.rpcMethod) {
            const cwd =
              slash.argsToCwd === false
                ? resolveActiveWorkspaceCwd({ hostId: ctx.hostId, workspaceId: ctx.workspaceId })
                : ctx.args.trim() ||
                  resolveActiveWorkspaceCwd({ hostId: ctx.hostId, workspaceId: ctx.workspaceId });
            await rpc.invoke(slash.rpcMethod, {
              ...(cwd ? { cwd } : {}),
              args: ctx.args,
              scope: ctx.scope,
              hostId: ctx.hostId,
              workspaceId: ctx.workspaceId,
              agentId: ctx.agentId,
            });
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `slashCommand:${slash.id}`, err, input.onErrorLog);
          throw err;
        }
      },
    });
    count += 1;
  }

  for (const matcher of c.markdownMatchers ?? []) {
    api.slots.registerMarkdownMatcher({
      id: matcher.id,
      pattern: matcher.pattern,
      flags: matcher.flags,
      label: matcher.label,
      render: (match) =>
        wrapRenderFault(
          pluginId,
          `markdownMatcher:${matcher.id}`,
          () =>
            DeclarativeMarkdownBadge({
              pluginId,
              matcherId: matcher.id,
              raw: match.raw,
              label: matcher.label,
              tone: matcher.tone,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const item of c.newWorkspaceItems ?? []) {
    api.slots.registerNewWorkspaceItem({
      id: item.id,
      label: item.label,
      description: item.description,
      icon: resolveIconName(item.icon),
      order: item.order,
      onSelect: async (handle) => {
        try {
          if (item.setTitle) handle.setTitle(item.setTitle);
          if (item.setOptions) {
            for (const [k, v] of Object.entries(item.setOptions)) {
              handle.setOption(k, v);
            }
          }
          if (item.setMetadata) {
            for (const [k, v] of Object.entries(item.setMetadata)) {
              handle.setMetadata(k, v);
            }
          }
          if (item.rpcMethod) {
            await rpc.invoke(item.rpcMethod, { title: handle.getTitle() });
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `newWorkspaceItem:${item.id}`, err, input.onErrorLog);
        }
      },
    });
    count += 1;
  }

  for (const src of c.attachmentSources ?? []) {
    api.slots.registerAttachmentSource({
      id: src.id,
      label: src.label,
      description: src.description,
      icon: src.icon,
      pick: async () => {
        try {
          if (src.rpcMethod) {
            const res = (await rpc.invoke(src.rpcMethod, {})) as
              | { label?: string; mimeType?: string; sizeBytes?: number; content?: string }
              | null;
            if (!res) return null;
            const content = typeof res.content === "string" ? res.content : "";
            return {
              label: typeof res.label === "string" ? res.label : src.label,
              mimeType: typeof res.mimeType === "string" ? res.mimeType : src.mimeType,
              sizeBytes:
                typeof res.sizeBytes === "number" ? res.sizeBytes : utf8ByteLength(content),
              content,
            };
          }
          const content = src.staticContent ?? "";
          return {
            label: src.label,
            mimeType: src.mimeType ?? "text/plain",
            sizeBytes: utf8ByteLength(content),
            content,
          };
        } catch (err) {
          logRedactedPluginError(pluginId, `attachmentSource:${src.id}`, err, input.onErrorLog);
          return null;
        }
      },
    });
    count += 1;
  }

  for (const tr of c.timelineRenderers ?? []) {
    api.slots.registerTimelineRenderer({
      id: tr.id,
      kind: tr.kind,
      version: tr.version,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `timelineRenderer:${tr.id}`,
          () =>
            DeclarativeTimelineCardView({
              pluginId,
              itemId: ctx.itemId,
              title: ctx.title ?? tr.title,
              kind: ctx.kind,
              version: ctx.version,
              data: ctx.data,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const tt of c.timelineTransformers ?? []) {
    api.slots.registerTimelineTransformer({
      id: tt.id,
      itemTypes: tt.itemTypes,
      order: tt.order,
      transform: (item) => {
        try {
          if (!tt.prefixText && !tt.suffixText) return item;
          if (!isPlainObject(item.item) || typeof item.item.text !== "string") {
            return item;
          }
          return {
            ...item,
            item: {
              ...item.item,
              text: `${tt.prefixText ?? ""}${item.item.text}${tt.suffixText ?? ""}`,
            },
          };
        } catch (err) {
          logRedactedPluginError(pluginId, `timelineTransformer:${tt.id}`, err, input.onErrorLog);
          return item;
        }
      },
    });
    count += 1;
  }

  for (const cb of c.codeBlockRenderers ?? []) {
    api.slots.registerCodeBlockRenderer({
      id: cb.id,
      languages: cb.languages,
      order: cb.order,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `codeBlockRenderer:${cb.id}`,
          () =>
            DeclarativeCodeBlockView({
              pluginId,
              rendererId: cb.id,
              title: cb.title,
              language: ctx.language,
              phase: ctx.phase,
              code: ctx.code,
              badge: cb.badge,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  return count;
}

export { PluginErrorCard, type DeclarativePluginSchema, type DeclarativeViewAction, type DeclarativeHtmlFrameConfig };
