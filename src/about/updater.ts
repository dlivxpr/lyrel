/**
 * Injectable adapter over `nsh/updater`, `appInfo()`, and `DesktopDaemon`
 * sidecar version parity coordination.
 */
import { appInfo, locale, platform, type AppInfo } from "nsh";
import {
  checkForUpdate,
  downloadUpdate,
  installAndRestart,
  installOnQuit,
  promptForUpdate,
  shellInfo,
  type AppUpdate,
  type ShellInfo,
  type UpdateProgress,
} from "nsh/updater";
import {
  DesktopDaemon,
  type SidecarUpdateCoordinationDto,
  type VersionReplaceResultDto,
} from "lyrel-native";
import { localDaemonHome } from "../runtime/localDaemonBootstrap";

export type UpdaterUiState =
  | { readonly kind: "idle" }
  | { readonly kind: "checking" }
  | { readonly kind: "upToDate" }
  | { readonly kind: "available"; readonly update: AppUpdate }
  | { readonly kind: "downloading"; readonly update: AppUpdate; readonly progress: UpdateProgress }
  | { readonly kind: "readyToInstall"; readonly update: AppUpdate }
  | { readonly kind: "installing"; readonly update: AppUpdate }
  | { readonly kind: "scheduledQuit"; readonly update: AppUpdate }
  | { readonly kind: "error"; readonly message: string };

export interface AboutPlatformHint {
  readonly desktop: boolean;
  readonly os: string;
}

export interface AboutUpdaterAdapter {
  appInfo(): AppInfo;
  shellInfo(): ShellInfo;
  platform(): AboutPlatformHint;
  checkForUpdate(opts?: { locale?: string | null }): Promise<AppUpdate | null>;
  downloadUpdate(
    onProgress: (progress: UpdateProgress) => void,
    signal?: AbortSignal,
  ): Promise<void>;
  promptForUpdate(opts?: { locale?: string | null; quiet?: boolean }): Promise<void>;
  installAndRestart(): Promise<void>;
  installOnQuit(): Promise<void>;
  inspectSidecarUpdate(expectedVersion: string): Promise<SidecarUpdateCoordinationDto | null>;
  prepareSidecarUpdate?(
    expectedVersion: string,
    force?: boolean,
  ): Promise<VersionReplaceResultDto | null>;
}

/** Returns whether binary install/update actions should be shown for the given runtime. */
export function isUpdaterInstallAllowed(
  info: Pick<AppInfo, "development">,
  plat: AboutPlatformHint,
): boolean {
  if (plat.os === "web") return false;
  if (!plat.desktop) return false;
  if (info.development) return false;
  return true;
}

/** Computes a safe integer download percentage (`0..100`) when total bytes are known. */
export function computeDownloadPercent(progress: UpdateProgress): number | null {
  if (typeof progress.total !== "number" || !Number.isFinite(progress.total) || progress.total <= 0) {
    return null;
  }
  return Math.max(0, Math.min(100, Math.round((progress.received / progress.total) * 100)));
}

export function resolveDefaultLyrelHome(explicit?: string): string {
  if (explicit && explicit.trim().length > 0) return explicit.trim();
  const bootstrapped = localDaemonHome();
  if (bootstrapped && bootstrapped.trim().length > 0) return bootstrapped.trim();
  if (platform.desktop && platform.os !== "web") {
    try {
      return DesktopDaemon.defaultHome();
    } catch {
      return "";
    }
  }
  return "";
}

/** Default production adapter delegating directly to `nsh`, `nsh/updater`, and `DesktopDaemon`. */
export function createDefaultAboutUpdaterAdapter(options?: {
  lyrelHome?: string;
}): AboutUpdaterAdapter {
  const resolveHome = () => resolveDefaultLyrelHome(options?.lyrelHome);
  return {
    appInfo: () => appInfo(),
    shellInfo: () => shellInfo(),
    platform: () => ({ desktop: platform.desktop, os: platform.os }),
    checkForUpdate: (opts) =>
      checkForUpdate({ locale: opts?.locale ?? locale() }),
    downloadUpdate: (onProgress, signal) =>
      downloadUpdate(onProgress, signal ? { signal } : undefined),
    promptForUpdate: (opts) =>
      promptForUpdate({
        locale: opts?.locale ?? locale(),
        quiet: opts?.quiet ?? false,
      }),
    installAndRestart: () => installAndRestart(),
    installOnQuit: () => installOnQuit(),
    async inspectSidecarUpdate(
      expectedVersion: string,
    ): Promise<SidecarUpdateCoordinationDto | null> {
      if (!platform.desktop || platform.os === "web") return null;
      const home = resolveHome();
      if (!home) return null;
      return DesktopDaemon.inspectSidecarUpdate(home, expectedVersion, null);
    },
    async prepareSidecarUpdate(
      expectedVersion: string,
      force = false,
    ): Promise<VersionReplaceResultDto | null> {
      if (!platform.desktop || platform.os === "web") return null;
      const home = resolveHome();
      if (!home) return null;
      return DesktopDaemon.prepareSidecarUpdate(home, expectedVersion, null, force);
    },
  };
}
