/**
 * Persisted client-device preferences for Settings sub-sections
 * (`OpenLocationSection`, `HostAppearanceSection`, `ExternalAppLinksRow`, `FilesSection`).
 * Keeps all signals private and exposes typed readers/updaters per NSH Coding Guides.
 */
import { signal, Storage } from "nsh";
import type { IconName } from "../../ui";

export type OpenInSidePaneSourceKey =
  | "explorerFiles"
  | "diffs"
  | "chatFiles"
  | "diffFiles"
  | "subagents";

export type OpenDestination = "main" | "side";
export type PullRequestOpenLocation = "main" | "side" | "explorer";
export type ServiceUrlBehavior = "ask" | "in-app" | "external";

export interface OpenInSidePanePreferences {
  readonly explorerFiles: boolean;
  readonly diffs: boolean;
  readonly chatFiles: boolean;
  readonly diffFiles: boolean;
  readonly subagents: boolean;
}

export interface OpenLocationPreferences {
  readonly openInSidePane: OpenInSidePanePreferences;
  readonly pullRequestOpenLocation: PullRequestOpenLocation;
  readonly serviceUrlBehavior: ServiceUrlBehavior;
}

export const OPEN_LOCATION_STORAGE_KEY = "lyrel.settings.openLocation.v1";

export const DEFAULT_OPEN_LOCATION_PREFERENCES: OpenLocationPreferences = {
  openInSidePane: {
    explorerFiles: true,
    diffs: true,
    chatFiles: true,
    diffFiles: false,
    subagents: true,
  },
  pullRequestOpenLocation: "side",
  serviceUrlBehavior: "ask",
};

const openLocationSignal = signal<OpenLocationPreferences>(DEFAULT_OPEN_LOCATION_PREFERENCES);
let openLocationHydrated = false;

export function openLocationPreferences(): OpenLocationPreferences {
  return openLocationSignal();
}

export async function hydrateOpenLocationPreferences(): Promise<void> {
  if (openLocationHydrated) return;
  openLocationHydrated = true;
  try {
    const raw = await Storage.getItem(OPEN_LOCATION_STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw) as Partial<OpenLocationPreferences>;
    const side = parsed.openInSidePane;
    const next: OpenLocationPreferences = {
      openInSidePane: {
        explorerFiles:
          typeof side?.explorerFiles === "boolean"
            ? side.explorerFiles
            : DEFAULT_OPEN_LOCATION_PREFERENCES.openInSidePane.explorerFiles,
        diffs:
          typeof side?.diffs === "boolean"
            ? side.diffs
            : DEFAULT_OPEN_LOCATION_PREFERENCES.openInSidePane.diffs,
        chatFiles:
          typeof side?.chatFiles === "boolean"
            ? side.chatFiles
            : DEFAULT_OPEN_LOCATION_PREFERENCES.openInSidePane.chatFiles,
        diffFiles:
          typeof side?.diffFiles === "boolean"
            ? side.diffFiles
            : DEFAULT_OPEN_LOCATION_PREFERENCES.openInSidePane.diffFiles,
        subagents:
          typeof side?.subagents === "boolean"
            ? side.subagents
            : DEFAULT_OPEN_LOCATION_PREFERENCES.openInSidePane.subagents,
      },
      pullRequestOpenLocation:
        parsed.pullRequestOpenLocation === "main" ||
        parsed.pullRequestOpenLocation === "side" ||
        parsed.pullRequestOpenLocation === "explorer"
          ? parsed.pullRequestOpenLocation
          : DEFAULT_OPEN_LOCATION_PREFERENCES.pullRequestOpenLocation,
      serviceUrlBehavior:
        parsed.serviceUrlBehavior === "ask" ||
        parsed.serviceUrlBehavior === "in-app" ||
        parsed.serviceUrlBehavior === "external"
          ? parsed.serviceUrlBehavior
          : DEFAULT_OPEN_LOCATION_PREFERENCES.serviceUrlBehavior,
    };
    openLocationSignal.set(next);
  } catch {
    // Keep defaults when storage is corrupt.
  }
}

export function updateOpenLocationPreferences(
  patch: Partial<Omit<OpenLocationPreferences, "openInSidePane">> & {
    openInSidePane?: Partial<OpenInSidePanePreferences>;
  },
): void {
  openLocationSignal.update((current) => {
    const next: OpenLocationPreferences = {
      openInSidePane: patch.openInSidePane
        ? { ...current.openInSidePane, ...patch.openInSidePane }
        : current.openInSidePane,
      pullRequestOpenLocation: patch.pullRequestOpenLocation ?? current.pullRequestOpenLocation,
      serviceUrlBehavior: patch.serviceUrlBehavior ?? current.serviceUrlBehavior,
    };
    void Storage.setItem(OPEN_LOCATION_STORAGE_KEY, JSON.stringify(next)).catch(() => {});
    return next;
  });
}

// ---------------------------------------------------------------------------
// Host Appearance (icon + color per hostId)
// ---------------------------------------------------------------------------

export type HostAppearanceIcon =
  | "server"
  | "laptop"
  | "desktop"
  | "mini"
  | "workstation"
  | "cloud"
  | "container"
  | "board"
  | "terminal";

export type HostAppearanceColor =
  | "none"
  | "violet"
  | "sky"
  | "emerald"
  | "orange"
  | "pink"
  | "indigo"
  | "teal"
  | "red"
  | "amber"
  | "blue";

export const HOST_APPEARANCE_ICONS: readonly HostAppearanceIcon[] = [
  "server",
  "laptop",
  "desktop",
  "mini",
  "workstation",
  "cloud",
  "container",
  "board",
  "terminal",
];

export const HOST_APPEARANCE_COLORS: readonly HostAppearanceColor[] = [
  "none",
  "violet",
  "sky",
  "emerald",
  "orange",
  "pink",
  "indigo",
  "teal",
  "red",
  "amber",
  "blue",
];

export function hostAppearanceIconToLucide(icon: HostAppearanceIcon | null): IconName {
  switch (icon) {
    case "laptop":
      return "laptop";
    case "desktop":
      return "monitor";
    case "mini":
      return "pc-case";
    case "workstation":
      return "cpu";
    case "cloud":
      return "cloud";
    case "container":
      return "container";
    case "board":
      return "hard-drive";
    case "terminal":
      return "terminal";
    case "server":
    default:
      return "server";
  }
}

export interface HostAppearanceEntry {
  readonly icon: HostAppearanceIcon | null;
  readonly color: HostAppearanceColor;
}

const HOST_APPEARANCE_STORAGE_KEY = "lyrel.hostAppearance.v1";
const hostAppearanceMapSignal = signal<Record<string, HostAppearanceEntry>>({});
let hostAppearanceHydrated = false;

export async function hydrateHostAppearance(): Promise<void> {
  if (hostAppearanceHydrated) return;
  hostAppearanceHydrated = true;
  try {
    const raw = await Storage.getItem(HOST_APPEARANCE_STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw) as Record<string, Partial<HostAppearanceEntry>>;
    if (!parsed || typeof parsed !== "object") return;
    const clean: Record<string, HostAppearanceEntry> = {};
    for (const [hostId, entry] of Object.entries(parsed)) {
      if (!entry || typeof entry !== "object") continue;
      clean[hostId] = {
        icon:
          entry.icon && HOST_APPEARANCE_ICONS.includes(entry.icon)
            ? entry.icon
            : null,
        color:
          entry.color && HOST_APPEARANCE_COLORS.includes(entry.color)
            ? entry.color
            : "none",
      };
    }
    hostAppearanceMapSignal.set(clean);
  } catch {
    // Ignore corrupt cache.
  }
}

export function getHostAppearance(hostId: string): HostAppearanceEntry {
  return hostAppearanceMapSignal()[hostId] ?? { icon: null, color: "none" };
}

export function setHostAppearance(
  hostId: string,
  patch: Partial<HostAppearanceEntry>,
): void {
  hostAppearanceMapSignal.update((current) => {
    const prev = current[hostId] ?? { icon: null, color: "none" as const };
    const next: Record<string, HostAppearanceEntry> = {
      ...current,
      [hostId]: {
        icon: patch.icon !== undefined ? patch.icon : prev.icon,
        color: patch.color !== undefined ? patch.color : prev.color,
      },
    };
    void Storage.setItem(HOST_APPEARANCE_STORAGE_KEY, JSON.stringify(next)).catch(() => {});
    return next;
  });
}

// ---------------------------------------------------------------------------
// External Protocol Approvals
// ---------------------------------------------------------------------------

export const EXTERNAL_PROTOCOL_APPROVALS_KEY = "lyrel.externalProtocol.allowedSchemes.v1";

export async function listApprovedExternalSchemes(): Promise<string[]> {
  try {
    const raw = await Storage.getItem(EXTERNAL_PROTOCOL_APPROVALS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((item): item is string => typeof item === "string" && item.trim().length > 0);
  } catch {
    return [];
  }
}

export async function resetApprovedExternalSchemes(): Promise<void> {
  await Storage.removeItem(EXTERNAL_PROTOCOL_APPROVALS_KEY);
}
