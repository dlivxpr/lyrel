import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime, TestGitFixture, type TempGitRepoDto } from "lyrel-native";

export function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

export interface SharedDaemonSession {
  readonly home: string;
  readonly listen: string;
  readonly url: string;
  readonly hostId: string;
  readonly serverId: string;
  readonly repoRoot?: string;
  readonly gitRepo?: TempGitRepoDto;
  readonly cleanup: () => Promise<void>;
}

/**
 * Returns an isolated directory path under the OS temp dir (never `.nsh/`).
 */
export function makeIsolatedTempDir(prefix = "lyrel-test"): string {
  const base = process.env.TEMP || process.env.TMPDIR || process.env.TMP;
  if (!base) {
    throw new Error("No OS temp directory environment variable (TEMP/TMPDIR/TMP) is set");
  }
  const sep = os.platform() === "windows" ? "\\" : "/";
  const suffix = `${Date.now()}-${Math.floor(Math.random() * 1_000_000)}`;
  return `${base}${sep}${prefix}-${suffix}`;
}

export function removeDirBestEffort(dir: string): void {
  try {
    TestGitFixture.removeTempDir(dir);
  } catch {
    // Best-effort cleanup on Windows transient handle release.
  }
}

export interface StartDaemonOptions {
  hostIdPrefix?: string;
  label?: string;
  connectHost?: boolean;
  withTempRepo?: { baseBranch?: string | null; extraBranch?: string | null };
  timeoutMs?: number;
}

/**
 * Starts one isolated `lyrel-daemon` under the OS temp directory (or a temp git fixture repo) and
 * returns an idempotent `cleanup()` hook that disconnects `HostRuntime`, stops the daemon, and
 * removes the temp directory.
 */
export async function startIsolatedDaemon(
  opts: StartDaemonOptions = {},
): Promise<SharedDaemonSession> {
  // Always allocate via native TestGitFixture so temp dirs live strictly under OS temp
  // (never `.nsh/`) without requiring `env` or `homeDir` NSH capabilities.
  const repo = TestGitFixture.createTempRepo(
    opts.withTempRepo?.baseBranch ?? null,
    opts.withTempRepo?.extraBranch ?? null,
  );
  const home = repo.daemonHome;
  const rootToRemove = repo.repoRoot;
  const hostId = `${opts.hostIdPrefix ?? "test_host"}_${Date.now()}_${Math.floor(Math.random() * 10000)}`;
  let started = false;
  let cleaned = false;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: daemonBinaryPath(),
      listen: "127.0.0.1:0",
      timeoutMs: opts.timeoutMs ?? 15_000,
    });
    started = true;
    const listen = probe.listen as string;
    const url = `ws://${listen}/ws`;

    let serverId = hostId;
    if (opts.connectHost !== false) {
      await HostRuntime.addHost({
        hostId,
        label: opts.label ?? "Test Host",
        url,
        transport: "directWs",
      });
      const connected = await HostRuntime.connect(hostId);
      serverId = connected.serverId || hostId;
    }

    const cleanup = async (): Promise<void> => {
      if (cleaned) return;
      cleaned = true;
      if (opts.connectHost !== false) {
        await HostRuntime.removeHost(hostId, true).catch(() => {});
      }
      if (started) {
        try {
          DesktopDaemon.stop(home, false);
        } catch {
          // Daemon may already have exited.
        }
      }
      removeDirBestEffort(rootToRemove);
    };

    return {
      home,
      listen,
      url,
      hostId,
      serverId,
      repoRoot: repo?.repoRoot,
      gitRepo: repo ?? undefined,
      cleanup,
    };
  } catch (err) {
    if (opts.connectHost !== false) {
      await HostRuntime.removeHost(hostId, true).catch(() => {});
    }
    if (started) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best effort.
      }
    }
    removeDirBestEffort(rootToRemove);
    throw err;
  }
}
