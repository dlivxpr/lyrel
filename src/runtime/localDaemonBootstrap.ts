import { appInfo, platform, signal, Storage } from "nsh";
import {
  DesktopDaemon,
  HostRuntime,
  type LocalDaemonProbeDto,
  type VersionReplaceResultDto,
} from "lyrel-native";
import { refreshDirectoryMirror } from "../components/directory_state";

export const LOCAL_DAEMON_HOST_ID = "local";
const SKIP_AUTO_DAEMON_KEY = "lyrel.bootstrap.skipAutoDaemon";
const MANAGE_BUILTIN_DAEMON_KEY = "lyrel.desktop.manageBuiltInDaemon";
const KEEP_RUNNING_AFTER_QUIT_KEY = "lyrel.desktop.keepRunningAfterQuit";

const manageBuiltInDaemonSignal = signal(true);
const keepRunningAfterQuitSignal = signal(false);

export function manageBuiltInDaemon(): boolean {
  return manageBuiltInDaemonSignal();
}

export function keepRunningAfterQuit(): boolean {
  return keepRunningAfterQuitSignal();
}

export async function hydrateDesktopDaemonPrefs(): Promise<void> {
  try {
    const [m, k] = await Promise.all([
      Storage.getItem(MANAGE_BUILTIN_DAEMON_KEY),
      Storage.getItem(KEEP_RUNNING_AFTER_QUIT_KEY),
    ]);
    if (m === "false") manageBuiltInDaemonSignal.set(false);
    else if (m === "true") manageBuiltInDaemonSignal.set(true);
    if (k === "true") keepRunningAfterQuitSignal.set(true);
    else if (k === "false") keepRunningAfterQuitSignal.set(false);
  } catch {
    // Storage unavailable; keep defaults.
  }
}

export async function setManageBuiltInDaemon(enabled: boolean): Promise<void> {
  manageBuiltInDaemonSignal.set(enabled);
  try {
    await Storage.setItem(MANAGE_BUILTIN_DAEMON_KEY, String(enabled));
  } catch {
    // Non-fatal in restricted storage environments.
  }
}

export async function setKeepRunningAfterQuit(enabled: boolean): Promise<void> {
  keepRunningAfterQuitSignal.set(enabled);
  try {
    await Storage.setItem(KEEP_RUNNING_AFTER_QUIT_KEY, String(enabled));
  } catch {
    // Non-fatal in restricted storage environments.
  }
}

export type LocalDaemonBootstrapPhase =
  | "idle"
  | "starting"
  | "ready"
  | "unavailable"
  | "error";

const bootstrapPhaseSignal = signal<LocalDaemonBootstrapPhase>("idle");
const bootstrapErrorSignal = signal<string | null>(null);
const bootstrapHomeSignal = signal<string | null>(null);
const bootstrapWarningSignal = signal<string | null>(null);

let bootstrapInFlight: Promise<boolean> | null = null;

export function localDaemonBootstrapPhase(): LocalDaemonBootstrapPhase {
  return bootstrapPhaseSignal();
}

export function localDaemonBootstrapError(): string | null {
  return bootstrapErrorSignal();
}

export function localDaemonBootstrapWarning(): string | null {
  return bootstrapWarningSignal();
}

export function localDaemonHome(): string | null {
  return bootstrapHomeSignal();
}

export interface LocalDaemonReconcileDeps {
  readonly development: boolean;
  readonly expectedVersion: string;
  readonly defaultHome: () => string;
  readonly probe: (home: string) => LocalDaemonProbeDto;
  readonly isAlive: (home: string) => boolean;
  readonly resolveExecutable: () => string | null;
  readonly prepareSidecarUpdate: (
    home: string,
    expectedVersion: string,
  ) => Promise<VersionReplaceResultDto>;
  readonly startManaged: (input: {
    home: string;
    executable: string;
    listen: string;
    timeoutMs: number;
  }) => Promise<LocalDaemonProbeDto>;
  readonly localHostname: () => string;
  readonly addAndConnectHost: (hostId: string, label: string, url: string) => Promise<void>;
}

function versionsMismatch(actual: string | null | undefined, expected: string): boolean {
  const norm = (s: string) => s.trim().replace(/^v/i, "");
  if (!actual || !expected) return false;
  return norm(actual) !== norm(expected);
}

/**
 * Reconciles a local desktop daemon with the packaged app version before attaching:
 * - External attach-only daemons are NEVER stopped or replaced (records a warning on mismatch).
 * - Managed daemons running a mismatched version in production builds coordinate via
 *   `prepareSidecarUpdate` (keeping detached terminal workers alive) and restart cleanly.
 */
export async function reconcileAndConnectLocalDaemon(
  deps: LocalDaemonReconcileDeps,
): Promise<{ ok: boolean; warning: string | null; home: string; error?: string }> {
  const home = deps.defaultHome();
  let probe = deps.probe(home);
  let alive = probe.found && deps.isAlive(home);
  let warning: string | null = null;

  if (alive && !deps.development && versionsMismatch(probe.version, deps.expectedVersion)) {
    if (probe.desktopManaged) {
      const prep = await deps.prepareSidecarUpdate(home, deps.expectedVersion);
      if (prep.action === "attachOnlyRefused") {
        warning = prep.message;
      } else {
        // Managed daemon stopped safely with keep_terminals=true; relaunch updated sidecar.
        alive = false;
      }
    } else {
      warning = `External daemon v${probe.version ?? "unknown"} does not match client v${deps.expectedVersion}; keeping attach-only connection.`;
    }
  }

  if (!alive) {
    const exe = deps.resolveExecutable();
    if (!exe) {
      return {
        ok: false,
        warning,
        home,
        error: "Local lyrel daemon executable not found; configure a remote host or bundle sidecar/lyrel.",
      };
    }
    try {
      probe = await deps.startManaged({
        home,
        executable: exe,
        listen: "127.0.0.1:6789",
        timeoutMs: 12_000,
      });
    } catch {
      probe = await deps.startManaged({
        home,
        executable: exe,
        listen: "127.0.0.1:0",
        timeoutMs: 12_000,
      });
    }
  }

  const listen = probe.listen;
  if (!listen) {
    return {
      ok: false,
      warning,
      home,
      error: "Local daemon started without reporting a listen address.",
    };
  }
  await deps.addAndConnectHost(LOCAL_DAEMON_HOST_ID, deps.localHostname(), `ws://${listen}/ws`);
  return { ok: true, warning, home };
}

/**
 * Ensures the isolated local `~/.lyrel` daemon is running and connected as the
 * default Local Host on desktop launches (matching Paseo's zero-config startup).
 *
 * Strictly skipped on Web/Mobile, inside automated `nsh test` runners, when
 * `LYREL_SKIP_AUTO_DAEMON=1`, or when hosts are already registered.
 */
export async function ensureLocalDesktopDaemon(): Promise<boolean> {
  if (!platform.desktop || platform.os === "web") {
    bootstrapPhaseSignal.set("unavailable");
    return false;
  }
  if (DesktopDaemon.isTestRunner()) {
    return false;
  }
  try {
    if ((await Storage.getItem(SKIP_AUTO_DAEMON_KEY)) === "1") {
      return false;
    }
    await hydrateDesktopDaemonPrefs();
    if (!manageBuiltInDaemonSignal()) {
      return false;
    }
  } catch {
    // Storage unavailable; proceed safely.
  }

  // If hosts are already registered in HostRuntime, connect any disconnected local host.
  const existingHosts = HostRuntime.listHosts();
  if (existingHosts.length > 0) {
    const localExisting = existingHosts.find((h) => h.hostId === LOCAL_DAEMON_HOST_ID);
    if (localExisting && localExisting.state !== "connected") {
      try {
        await HostRuntime.connect(localExisting.hostId);
        await refreshDirectoryMirror();
      } catch {
        // Keep existing host state; user can inspect/retry from Hosts settings.
      }
    }
    bootstrapPhaseSignal.set("ready");
    return true;
  }

  if (bootstrapInFlight) {
    return bootstrapInFlight;
  }

  bootstrapInFlight = (async () => {
    bootstrapPhaseSignal.set("starting");
    bootstrapErrorSignal.set(null);
    bootstrapWarningSignal.set(null);
    try {
      const info = appInfo();
      const res = await reconcileAndConnectLocalDaemon({
        development: Boolean(info.development),
        expectedVersion: info.version ?? "0.1.0",
        defaultHome: () => DesktopDaemon.defaultHome(),
        probe: (home) => DesktopDaemon.probe(home),
        isAlive: (home) => DesktopDaemon.isAlive(home),
        resolveExecutable: () => DesktopDaemon.resolveDaemonExecutable(),
        prepareSidecarUpdate: async (home, expectedVersion) =>
          DesktopDaemon.prepareSidecarUpdate(home, expectedVersion, null, false),
        startManaged: (input) => DesktopDaemon.startManaged(input),
        localHostname: () => DesktopDaemon.localHostname(),
        addAndConnectHost: async (hostId, label, url) => {
          await HostRuntime.addHost({
            hostId,
            label,
            url,
            transport: "directWs",
          });
          await HostRuntime.connect(hostId);
          await refreshDirectoryMirror();
        },
      });
      bootstrapHomeSignal.set(res.home);
      bootstrapWarningSignal.set(res.warning);
      if (!res.ok) {
        bootstrapPhaseSignal.set(res.error?.includes("not found") ? "unavailable" : "error");
        bootstrapErrorSignal.set(res.error ?? "Local daemon startup failed");
        return false;
      }
      bootstrapPhaseSignal.set("ready");
      return true;
    } catch (err) {
      bootstrapPhaseSignal.set("error");
      bootstrapErrorSignal.set(String(err));
      return false;
    } finally {
      bootstrapInFlight = null;
    }
  })();

  return bootstrapInFlight;
}
