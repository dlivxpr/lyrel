/**
 * Injectable Provider CLI detector and local managed Daemon controller used by
 * [`OnboardingWizard`]. Matches existing `ProvidersSettingsSection` (`HostRuntime`)
 * and `DesktopDaemon` boundaries without spawning shells directly from TSX.
 */
import { platform } from "nsh";
import {
  DesktopDaemon,
  HostRuntime,
  type HostApi,
  type LocalDaemonProbeDto,
} from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import { parseClientError } from "../runtime/errors";

export const DEFAULT_LOCAL_DAEMON_LISTEN = "127.0.0.1:6789";

export type ProviderAvailabilityState = "available" | "unavailable" | "unknown";

export interface DetectedProviderItem {
  readonly id: string;
  readonly displayName: string;
  readonly state: ProviderAvailabilityState;
  readonly version?: string;
  readonly detail?: string;
  readonly installHint: string;
}

export interface ProviderDetectionResult {
  readonly items: readonly DetectedProviderItem[];
  readonly source: "daemon" | "offline-catalog";
  readonly error?: string;
}

export interface ProviderCliDetector {
  detect(): Promise<ProviderDetectionResult>;
}

const OFFLINE_PROVIDER_CATALOG: readonly DetectedProviderItem[] = [
  {
    id: "claude",
    displayName: "Claude Code",
    state: "unknown",
    installHint: "npm install -g @anthropic-ai/claude-code",
  },
  {
    id: "codex",
    displayName: "Codex",
    state: "unknown",
    installHint: "npm install -g @openai/codex",
  },
  {
    id: "opencode",
    displayName: "OpenCode",
    state: "unknown",
    installHint: "npm install -g opencode-ai",
  },
  {
    id: "gemini",
    displayName: "Gemini CLI",
    state: "unknown",
    installHint: "npm install -g @google/gemini-cli",
  },
];

function installHintForProvider(providerId: string): string {
  const known = OFFLINE_PROVIDER_CATALOG.find(
    (entry) => entry.id === providerId.toLowerCase(),
  );
  if (known) return known.installHint;
  return `Install the "${providerId}" CLI on the Host and ensure it is on PATH.`;
}

/** Default detector querying connected Host `HostApi.listAvailableProviders()`. */
export function createDefaultProviderCliDetector(): ProviderCliDetector {
  return {
    async detect(): Promise<ProviderDetectionResult> {
      const connected = hostsMirror().find((h) => h.state === "connected") ?? null;
      if (!connected) {
        return {
          items: OFFLINE_PROVIDER_CATALOG,
          source: "offline-catalog",
        };
      }
      let api: HostApi | null = null;
      try {
        api = HostRuntime.getApi(connected.hostId);
        const list = await api.listAvailableProviders();
        if (list.length === 0) {
          return {
            items: OFFLINE_PROVIDER_CATALOG,
            source: "daemon",
          };
        }
        const items: DetectedProviderItem[] = list.map((p) => ({
          id: p.provider,
          displayName: p.displayName ?? p.provider,
          state: p.available ? "available" : "unavailable",
          detail: p.extends ? `Extends ${p.extends}` : undefined,
          installHint: installHintForProvider(p.provider),
        }));
        return {
          items,
          source: "daemon",
        };
      } catch (err) {
        const parsed = parseClientError(err);
        return {
          items: OFFLINE_PROVIDER_CATALOG,
          source: "offline-catalog",
          error: parsed.message,
        };
      } finally {
        api?.dispose();
      }
    },
  };
}

export interface LocalDaemonController {
  /** Whether managing a local Daemon process is supported on this platform. */
  isSupported(): boolean;
  /** Default listen address displayed to the user (`127.0.0.1:6789`). */
  defaultListen(): string;
  /** Probes current local Daemon state (`$LYREL_HOME/lyrel.pid`). */
  probe(): Promise<LocalDaemonProbeDto>;
  /** Starts a `desktopManaged: true` local Daemon on `listen`. */
  startManaged(listen: string): Promise<LocalDaemonProbeDto>;
  /** Stops a `desktopManaged: true` local Daemon (refuses external attach-only Daemons). */
  stopManaged(keepTerminals?: boolean): Promise<string>;
}

export interface DefaultLocalDaemonControllerOptions {
  readonly home?: string;
  readonly executable?: string;
  readonly listen?: string;
}

const NOT_RUNNING_PROBE: LocalDaemonProbeDto = {
  found: false,
  desktopManaged: false,
  attachOnly: false,
  pid: null,
  listen: null,
  serverId: null,
  ownerEndpoint: null,
  version: null,
};

/** Default desktop local Daemon controller backed by `DesktopDaemon`. */
export function createDefaultLocalDaemonController(
  options: DefaultLocalDaemonControllerOptions = {},
): LocalDaemonController {
  const defaultListen = options.listen ?? DEFAULT_LOCAL_DAEMON_LISTEN;
  const home = options.home ?? "";
  const executable = options.executable ?? "lyrel";

  const supported = () => platform.desktop && platform.os !== "web";

  return {
    isSupported: supported,
    defaultListen: () => defaultListen,
    async probe(): Promise<LocalDaemonProbeDto> {
      if (!supported()) {
        throw Object.assign(new Error("Local Daemon management is unavailable on this platform."), {
          code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM",
        });
      }
      if (!home) {
        return NOT_RUNNING_PROBE;
      }
      return DesktopDaemon.probe(home);
    },
    async startManaged(listen: string): Promise<LocalDaemonProbeDto> {
      if (!supported()) {
        throw Object.assign(new Error("Local Daemon management is unavailable on this platform."), {
          code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM",
        });
      }
      return DesktopDaemon.startManaged({
        home,
        executable,
        listen,
        timeoutMs: 12_000,
      });
    },
    async stopManaged(keepTerminals = true): Promise<string> {
      if (!supported()) {
        throw Object.assign(new Error("Local Daemon management is unavailable on this platform."), {
          code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM",
        });
      }
      if (!home) return "not_running";
      return DesktopDaemon.stop(home, keepTerminals);
    },
  };
}
