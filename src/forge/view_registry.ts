/**
 * Client-side **Forge** view registry (Part 3 of Lyrel's 3-place Forge
 * registration architecture). Composed strictly from `src/ui/` types — zero
 * direct `nsh/base` imports, zero raw colors or palette classes.
 */
import type { BadgeVariant, IconName, IconTone } from "../ui";
import { getForgeLogic } from "./brand_registry";

export type ForgePanelSectionId = "summary" | "checks" | "timeline" | "actions";

export interface ForgeViewDefinition {
  readonly id: string;
  readonly iconName: IconName;
  readonly iconTone: IconTone;
  readonly brandBadgeVariant: BadgeVariant;
  readonly sections: readonly ForgePanelSectionId[];
}

const DEFAULT_SECTIONS: readonly ForgePanelSectionId[] = [
  "summary",
  "checks",
  "timeline",
  "actions",
];

const DEFAULT_FORGE_VIEWS: readonly ForgeViewDefinition[] = [
  {
    id: "github",
    iconName: "git-branch",
    iconTone: "foreground",
    brandBadgeVariant: "secondary",
    sections: DEFAULT_SECTIONS,
  },
  {
    id: "gitlab",
    iconName: "git-branch",
    iconTone: "warning",
    brandBadgeVariant: "warning",
    sections: DEFAULT_SECTIONS,
  },
  {
    id: "gitea",
    iconName: "globe",
    iconTone: "success",
    brandBadgeVariant: "success",
    sections: DEFAULT_SECTIONS,
  },
  {
    id: "forgejo",
    iconName: "globe",
    iconTone: "info",
    brandBadgeVariant: "info",
    sections: DEFAULT_SECTIONS,
  },
  {
    id: "codeberg",
    iconName: "globe",
    iconTone: "info",
    brandBadgeVariant: "info",
    sections: DEFAULT_SECTIONS,
  },
];

const FALLBACK_FORGE_VIEW: ForgeViewDefinition = DEFAULT_FORGE_VIEWS[0];

const forgeViewRegistry = new Map<string, ForgeViewDefinition>();
for (const entry of DEFAULT_FORGE_VIEWS) {
  forgeViewRegistry.set(entry.id, entry);
}

/** Registers or overrides a **Forge** view definition keyed by lowercase brand id. */
export function registerForgeView(def: ForgeViewDefinition): void {
  const key = def.id.trim().toLowerCase();
  if (!key) return;
  forgeViewRegistry.set(key, {
    ...def,
    id: key,
    sections: [...def.sections],
  });
}

/** Looks up the view definition for `brandId`, falling back to its adapter family or default. */
export function getForgeView(brandId?: string | null): ForgeViewDefinition {
  if (!brandId) return FALLBACK_FORGE_VIEW;
  const key = brandId.trim().toLowerCase();
  const direct = forgeViewRegistry.get(key);
  if (direct) return direct;
  const family = getForgeLogic(key).adapterFamily;
  return forgeViewRegistry.get(family) ?? FALLBACK_FORGE_VIEW;
}

/** Returns the semantic `BadgeVariant` for a normalized **Change request** state. */
export function getChangeRequestStateBadgeVariant(state: string): BadgeVariant {
  const norm = state.toLowerCase();
  if (norm === "open") return "success";
  if (norm === "merged") return "info";
  if (norm === "draft") return "secondary";
  if (norm === "closed") return "destructive";
  return "outline";
}

/** Returns the semantic `BadgeVariant` and Lucide icon name for a CI check state. */
export function getCiCheckVisual(state: string): {
  readonly badgeVariant: BadgeVariant;
  readonly iconName: IconName;
  readonly iconTone: IconTone;
} {
  const norm = state.toLowerCase();
  if (norm === "success") {
    return { badgeVariant: "success", iconName: "check-circle", iconTone: "success" };
  }
  if (norm === "failure" || norm === "error") {
    return { badgeVariant: "destructive", iconName: "alert-circle", iconTone: "destructive" };
  }
  if (norm === "pending") {
    return { badgeVariant: "warning", iconName: "loader", iconTone: "warning" };
  }
  if (norm === "cancelled" || norm === "skipped") {
    return { badgeVariant: "outline", iconName: "minus", iconTone: "muted-foreground" };
  }
  return { badgeVariant: "secondary", iconName: "info", iconTone: "muted-foreground" };
}
