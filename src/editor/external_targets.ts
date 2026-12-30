import { EditorTargets, HostApi, HostRuntime } from "lyrel-native";

export type ExternalTargetKind = "editor" | "fileManager";
export type ExternalTargetPlatform = "desktop" | "windows" | "macos" | "linux";

export interface ExternalTarget {
  readonly id: string;
  readonly label: string;
  readonly kind: ExternalTargetKind;
  readonly platform: ExternalTargetPlatform;
  readonly supportsLineColumn: boolean;
}

export interface ExternalTargetProjection {
  readonly platform: string;
  readonly nativeActionsAvailable: boolean;
  readonly probeAvailable: boolean;
  readonly registry: readonly ExternalTarget[];
  readonly available: readonly ExternalTarget[];
  readonly editors: readonly ExternalTarget[];
  readonly fileManagers: readonly ExternalTarget[];
}

/**
 * Projects the metadata-only native registry into UI choices. `available` is
 * intentionally empty until platform probing is implemented; callers must not
 * present a target-specific launch action from registry metadata alone.
 */
export function projectExternalTargets(
  registry: readonly ExternalTarget[],
  available: readonly ExternalTarget[],
  platform: string,
  probeAvailable: boolean,
): ExternalTargetProjection {
  const supported = new Set(available.map((target) => target.id));
  const nativeActionsAvailable = platform !== "web" && platform !== "ios" && platform !== "android";
  const filteredAvailable = available.filter((target) => supported.has(target.id));
  return {
    platform,
    nativeActionsAvailable,
    probeAvailable,
    registry,
    available: filteredAvailable,
    editors: filteredAvailable.filter((target) => target.kind === "editor"),
    fileManagers: filteredAvailable.filter((target) => target.kind === "fileManager"),
  };
}

/** Returns the persisted target only when it is part of the current available set. */
export function resolvePreferredExternalTarget(
  preferredId: string | null | undefined,
  available: readonly ExternalTarget[],
): ExternalTarget | null {
  if (!preferredId) return null;
  return available.find((target) => target.id === preferredId) ?? null;
}

/** Opens a path with the host OS default handler through the existing HostApi. */
export async function openWithDefaultApplication(hostId: string, path: string): Promise<boolean> {
  const api = HostRuntime.getApi(hostId);
  try {
    return await HostApi.openPath(api, path);
  } finally {
    api.dispose();
  }
}

/** Reveals a path with the host OS file manager through the existing HostApi. */
export async function revealWithDefaultFileManager(hostId: string, path: string): Promise<boolean> {
  const api = HostRuntime.getApi(hostId);
  try {
    return await HostApi.revealPath(api, path);
  } finally {
    api.dispose();
  }
}

/** Loads the registry and the honest (currently unprobed) availability view. */
function normalizeNativeTarget(target: {
  id: string;
  label: string;
  kind: string;
  platform: string;
  supportsLineColumn: boolean;
}): ExternalTarget {
  return {
    id: target.id,
    label: target.label,
    kind: target.kind === "fileManager" ? "fileManager" : "editor",
    platform:
      target.platform === "windows" || target.platform === "macos" || target.platform === "linux"
        ? target.platform
        : "desktop",
    supportsLineColumn: target.supportsLineColumn,
  };
}

export function readExternalTargetProjection(): ExternalTargetProjection {
  return projectExternalTargets(
    EditorTargets.list().map(normalizeNativeTarget),
    EditorTargets.available().map(normalizeNativeTarget),
    EditorTargets.platformHint(),
    EditorTargets.nativeProbeAvailable(),
  );
}
