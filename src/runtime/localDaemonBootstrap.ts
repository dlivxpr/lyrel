import { platform, signal, Storage } from "nsh";
import { DesktopDaemon, HostRuntime } from "lyrel-native";
import { refreshDirectoryMirror } from "../components/directory_state";

export const LOCAL_DAEMON_HOST_ID = "local";
const SKIP_AUTO_DAEMON_KEY = "lyrel.bootstrap.skipAutoDaemon";

export type LocalDaemonBootstrapPhase =
  | "idle"
  | "starting"
  | "ready"
  | "unavailable"
  | "error";

const bootstrapPhaseSignal = signal<LocalDaemonBootstrapPhase>("idle");
const bootstrapErrorSignal = signal<string | null>(null);
const bootstrapHomeSignal = signal<string | null>(null);

let bootstrapInFlight: Promise<boolean> | null = null;

export function localDaemonBootstrapPhase(): LocalDaemonBootstrapPhase {
  return bootstrapPhaseSignal();
}

export function localDaemonBootstrapError(): string | null {
  return bootstrapErrorSignal();
}

export function localDaemonHome(): string | null {
  return bootstrapHomeSignal();
}

/**
 * Ensures the isolated local `~/.lyrel` daemon is running and connected as the
 * default Local Host on desktop launches (matching Paseo's zero-config startup).
 *
 * Strictly skipped on Web/Mobile, inside automated `nsh test` runners, when
 * `LYREL_SKIP_AUTO_DAEMON=1`, or when hosts are already registered.
 */
export async function ensureLocalDesktopDaemon(): Promise<boolean> {
  if (!platform.desktop) {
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
    try {
      const home = DesktopDaemon.defaultHome();
      bootstrapHomeSignal.set(home);

      let probe = DesktopDaemon.probe(home);
      const alive = probe.found && DesktopDaemon.isAlive(home);

      if (!alive) {
        const exe = DesktopDaemon.resolveDaemonExecutable();
        if (!exe) {
          bootstrapPhaseSignal.set("unavailable");
          bootstrapErrorSignal.set(
            "Local lyrel-daemon executable not found; configure a remote host or build lyrel-daemon.",
          );
          return false;
        }
        try {
          probe = await DesktopDaemon.startManaged({
            home,
            executable: exe,
            listen: "127.0.0.1:6789",
            timeoutMs: 12_000,
          });
        } catch {
          // Port 6789 may already be bound on this machine; fall back cleanly to an ephemeral port.
          probe = await DesktopDaemon.startManaged({
            home,
            executable: exe,
            listen: "127.0.0.1:0",
            timeoutMs: 12_000,
          });
        }
      }

      const listen = probe.listen;
      if (!listen) {
        throw new Error("Local daemon started without reporting a listen address.");
      }

      const label = DesktopDaemon.localHostname();
      const wsUrl = `ws://${listen}/ws`;
      await HostRuntime.addHost({
        hostId: LOCAL_DAEMON_HOST_ID,
        label,
        url: wsUrl,
        transport: "directWs",
      });
      await HostRuntime.connect(LOCAL_DAEMON_HOST_ID);
      await refreshDirectoryMirror();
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
