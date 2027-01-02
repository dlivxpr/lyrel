import {
  createPluginClientApi,
  deactivatePlugin,
  HOST_EXTENSION_API_VERSION,
  isExtensionApiCompatible,
  registerPluginCleanup,
  type ManagedExtensionStatus,
} from "../extensions_runtime";
import {
  logRedactedPluginError,
  registerAllContributions,
} from "./contribution_binder";
import { parseClientContributionsJson } from "./manifest_parser";
import type {
  ClientContributionRpcClient,
  PluginBundleCacheLike,
} from "./specs";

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
