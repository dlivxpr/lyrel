import type { IconName } from "../ui";

export type SettingsSectionId =
  | "general"
  | "hosts"
  | "appearance"
  | "sidebar"
  | "chat"
  | "shortcuts"
  | "notifications"
  | "about"
  | "providers"
  | "agent-profiles"
  | "tools"
  | "projects"
  | "workspaces"
  | "speech"
  | "usage"
  | "terminals"
  | "plugins"
  | "devices"
  | "mcp-server"
  | "daemon";

export interface SettingsNavItem {
  readonly id: SettingsSectionId;
  readonly icon: IconName;
  readonly labelKey: string;
}

export interface SettingsNavGroup {
  readonly id: "device" | "host";
  readonly labelKey: "settingsNav.thisDevice" | "settingsNav.hostGroup";
  readonly items: readonly SettingsNavItem[];
}

export const SETTINGS_NAV_GROUPS: readonly SettingsNavGroup[] = [
  {
    id: "device",
    labelKey: "settingsNav.thisDevice",
    items: [
      { id: "general", icon: "settings", labelKey: "settingsNav.general" },
      { id: "hosts", icon: "laptop", labelKey: "settingsNav.hosts" },
      { id: "appearance", icon: "palette", labelKey: "settingsNav.appearance" },
      { id: "sidebar", icon: "panel-left", labelKey: "settingsNav.sidebar" },
      { id: "chat", icon: "message-square", labelKey: "settingsNav.chatAndPanes" },
      { id: "shortcuts", icon: "keyboard", labelKey: "settingsNav.shortcuts" },
      { id: "notifications", icon: "bell", labelKey: "settingsNav.notifications" },
      { id: "about", icon: "info", labelKey: "settingsNav.about" },
    ],
  },
  {
    id: "host",
    labelKey: "settingsNav.hostGroup",
    items: [
      { id: "providers", icon: "boxes", labelKey: "settingsNav.providers" },
      { id: "agent-profiles", icon: "layers", labelKey: "settingsNav.agentProfiles" },
      { id: "tools", icon: "sparkles", labelKey: "settingsNav.toolsAndPrompts" },
      { id: "projects", icon: "folder-open", labelKey: "settingsNav.projects" },
      { id: "workspaces", icon: "folder-git-2", labelKey: "settingsNav.workspaces" },
      { id: "speech", icon: "mic", labelKey: "settingsNav.voice" },
      { id: "usage", icon: "gauge", labelKey: "settingsNav.usage" },
      { id: "terminals", icon: "terminal", labelKey: "settingsNav.terminals" },
      { id: "plugins", icon: "blocks", labelKey: "settingsNav.plugins" },
      { id: "devices", icon: "smartphone", labelKey: "settingsNav.devices" },
      { id: "mcp-server", icon: "cable", labelKey: "settingsNav.mcpServer" },
      { id: "daemon", icon: "server", labelKey: "settingsNav.daemon" },
    ],
  },
];

export type SettingsLayout = "list" | "split" | "triple";

/** Returns the settings navigation layout for the available desktop/mobile width. */
export function resolveSettingsLayout(width: number): SettingsLayout {
  if (!Number.isFinite(width) || width < 720) return "list";
  return width >= 1280 ? "triple" : "split";
}

/** Whether a settings section uses the 3-column `SettingsListAndItem` master/detail shell. */
export function isMasterDetailSettingsSection(section: SettingsSectionId): boolean {
  return section === "projects" || section === "providers" || section === "agent-profiles";
}

/** Normalizes aliases and rejects unknown deep-link sections. */
export function normalizeSettingsSection(raw: string | undefined): SettingsSectionId {
  if (!raw) return "general";
  if (raw === "voice") return "speech";
  for (const group of SETTINGS_NAV_GROUPS) {
    if (group.items.some((item) => item.id === raw)) return raw as SettingsSectionId;
  }
  return "general";
}

export function settingsNavItems(group: "device" | "host"): readonly SettingsNavItem[] {
  return SETTINGS_NAV_GROUPS.find((entry) => entry.id === group)?.items ?? [];
}

export interface SettingsResponsiveProjection {
  readonly layout: SettingsLayout;
  readonly showNavigation: boolean;
  readonly showDetail: boolean;
  readonly showBack: boolean;
}

/** Projects route + viewport into the list/detail shell without inventing a new route kind. */
export function projectSettingsResponsive(
  width: number,
  section: string | undefined,
  mobileDetail = false,
): SettingsResponsiveProjection {
  const layout = resolveSettingsLayout(width);
  const active = normalizeSettingsSection(section);
  const showDetail = layout !== "list" || mobileDetail || active !== "general";
  return {
    layout,
    showNavigation: layout !== "list" || !showDetail,
    showDetail,
    showBack: layout === "list" && showDetail,
  };
}
