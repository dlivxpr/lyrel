import { HostRuntime } from "lyrel-native";
import type { ClientContributionRpcClient } from "./specs";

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
