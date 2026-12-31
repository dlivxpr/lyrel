/**
 * Injectable adapter over `nsh/updater`, `appInfo()`, and `DesktopDaemon`
 * sidecar version parity coordination.
 */
import { appInfo, locale, platform, Storage, type AppInfo } from "nsh";
import {
  checkForPackage,
  checkForUpdate,
  downloadPackage,
  downloadUpdate,
  installAndRestart,
  installOnQuit,
  promptForUpdate,
  restartToPackage,
  runningPackage,
  shellInfo,
  type AppUpdate,
  type PackageCheckOptions,
  type PackageUpdate,
  type RunningPackage,
  type ShellInfo,
  type UpdateProgress,
} from "nsh/updater";
import {
  DesktopDaemon,
  type SidecarUpdateCoordinationDto,
  type VersionReplaceResultDto,
} from "lyrel-native";
import { localDaemonHome } from "../runtime/localDaemonBootstrap";

/** Release channel selected for full-app desktop updates. */
export type UpdateChannel = "stable" | "beta";

/** Storage key persisting the selected full-app update channel. */
export const UPDATE_CHANNEL_STORAGE_KEY = "lyrel.updater.channel.v1";

/** Automatic desktop update check/download policy matching Paseo. */
export type AutoUpdateMode = "automatic" | "notify" | "off";

/** Storage key persisting the automatic desktop update mode. */
export const AUTO_UPDATE_MODE_STORAGE_KEY = "lyrel.updater.autoMode.v1";

/** Minimal async key-value storage contract used to persist the update channel. */
export interface UpdateChannelStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

/** Normalizes arbitrary persisted text into a valid update channel, defaulting to `"stable"`. */
export function normalizeUpdateChannel(raw: string | null | undefined): UpdateChannel {
  return raw === "beta" ? "beta" : "stable";
}

/** Normalizes arbitrary persisted text into a valid auto-update mode, defaulting to `"automatic"`. */
export function normalizeAutoUpdateMode(raw: string | null | undefined): AutoUpdateMode {
  if (raw === "notify" || raw === "off") return raw;
  return "automatic";
}

/** Reads the persisted full-app update channel from local storage. */
export async function loadUpdateChannel(
  storage: UpdateChannelStorage = Storage,
): Promise<UpdateChannel> {
  try {
    return normalizeUpdateChannel(await storage.getItem(UPDATE_CHANNEL_STORAGE_KEY));
  } catch {
    return "stable";
  }
}

/** Persists the selected full-app update channel to local storage. */
export async function saveUpdateChannel(
  channel: UpdateChannel,
  storage: UpdateChannelStorage = Storage,
): Promise<void> {
  try {
    await storage.setItem(UPDATE_CHANNEL_STORAGE_KEY, channel);
  } catch {
    // Ignore storage persistence failures so channel selection remains usable in memory.
  }
}

/** Reads the persisted automatic update mode from local storage. */
export async function loadAutoUpdateMode(
  storage: UpdateChannelStorage = Storage,
): Promise<AutoUpdateMode> {
  try {
    return normalizeAutoUpdateMode(await storage.getItem(AUTO_UPDATE_MODE_STORAGE_KEY));
  } catch {
    return "automatic";
  }
}

/** Persists the selected automatic update mode to local storage. */
export async function saveAutoUpdateMode(
  mode: AutoUpdateMode,
  storage: UpdateChannelStorage = Storage,
): Promise<void> {
  try {
    await storage.setItem(AUTO_UPDATE_MODE_STORAGE_KEY, mode);
  } catch {
    // Ignore storage persistence failures so mode selection remains usable in memory.
  }
}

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

/** UI state machine for signed TSX/UI hot-update (OTA) packages. */
export type OtaPackageUiState =
  | { readonly kind: "idle" }
  | { readonly kind: "checking" }
  | { readonly kind: "upToDate" }
  | { readonly kind: "available"; readonly pkg: PackageUpdate }
  | { readonly kind: "downloading"; readonly pkg: PackageUpdate; readonly progress: UpdateProgress }
  | { readonly kind: "readyToRestart"; readonly pkg: PackageUpdate }
  | { readonly kind: "restarting"; readonly pkg: PackageUpdate }
  | { readonly kind: "error"; readonly message: string };

export interface AboutPlatformHint {
  readonly desktop: boolean;
  readonly os: string;
}

export interface AboutUpdaterAdapter {
  appInfo(): AppInfo;
  shellInfo(): ShellInfo;
  platform(): AboutPlatformHint;
  checkForUpdate(opts?: {
    channel?: UpdateChannel | null;
    locale?: string | null;
  }): Promise<AppUpdate | null>;
  downloadUpdate(
    onProgress: (progress: UpdateProgress) => void,
    signal?: AbortSignal,
  ): Promise<void>;
  promptForUpdate(opts?: {
    channel?: UpdateChannel | null;
    locale?: string | null;
    quiet?: boolean;
  }): Promise<void>;
  installAndRestart(): Promise<void>;
  installOnQuit(): Promise<void>;
  inspectSidecarUpdate(expectedVersion: string): Promise<SidecarUpdateCoordinationDto | null>;
  prepareSidecarUpdate?(
    expectedVersion: string,
    force?: boolean,
  ): Promise<VersionReplaceResultDto | null>;
  /** Returns the signed TSX package currently running, or `null` for the bundled build. */
  runningPackage?(): RunningPackage | null;
  /** Checks for a newer signed TSX/UI hot-update package (`PackageCheckOptions` has no `channel`). */
  checkForPackage?(opts?: PackageCheckOptions | null): Promise<PackageUpdate | null>;
  /** Downloads the hot-update package found by the last `checkForPackage`. */
  downloadPackage?(onProgress?: ((progress: UpdateProgress) => void) | null): Promise<void>;
  /** Restarts into the downloaded hot-update package (same-process restart on iOS/Android). */
  restartToPackage?(): Promise<void>;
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

/** Returns whether TSX hot-update (OTA) package controls should be shown (all non-dev native platforms). */
export function isPackageUpdateAllowed(
  info: Pick<AppInfo, "development">,
  plat: AboutPlatformHint,
): boolean {
  if (plat.os === "web") return false;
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
      checkForUpdate({
        channel: opts?.channel ?? undefined,
        locale: opts?.locale ?? locale(),
      }),
    downloadUpdate: (onProgress, signal) =>
      downloadUpdate(onProgress, signal ? { signal } : undefined),
    promptForUpdate: (opts) =>
      promptForUpdate({
        channel: opts?.channel ?? undefined,
        locale: opts?.locale ?? locale(),
        quiet: opts?.quiet ?? false,
      }),
    installAndRestart: () => installAndRestart(),
    installOnQuit: () => installOnQuit(),
    runningPackage: () => runningPackage(),
    checkForPackage: (opts) =>
      checkForPackage({
        locale: opts?.locale ?? locale(),
        url: opts?.url ?? undefined,
      }),
    downloadPackage: (onProgress) => downloadPackage(onProgress ?? null),
    restartToPackage: () => restartToPackage(),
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
