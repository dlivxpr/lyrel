/**
 * Pure-logic multi-**Forge** brand metadata registry.
 *
 * ZERO UI imports — safe to import from tests, background helpers, and view
 * layers alike. Implements the client-side brand registry half of Lyrel's
 * 3-place Forge registration architecture:
 * 1. Protocol manifest (`lyrel-protocol::forge_manifest::FORGE_DEFINITIONS`)
 * 2. Client brand metadata registry (this module)
 * 3. Client view registry (`src/forge/view_registry.ts`)
 */

export interface ForgeSignInRecipe {
  readonly cli: string;
  readonly loginArgs: readonly string[];
  readonly hostFlag: string;
  readonly commandHint: string;
}

export interface ForgeLogicDefinition {
  readonly id: string;
  readonly displayName: string;
  readonly adapterFamily: string;
  readonly changeRequestAbbrev: string;
  readonly changeRequestNoun: string;
  readonly changeRequestNumberPrefix: string;
  readonly issueNumberPrefix: string;
  readonly iconKind: string;
  readonly signIn: ForgeSignInRecipe;
  readonly cloudHosts: readonly string[];
}

export type ForgeBadgeSemanticVariant =
  | "default"
  | "secondary"
  | "outline"
  | "success"
  | "warning"
  | "info"
  | "destructive";

export interface ForgeCheckTraitMeta {
  readonly trait: string;
  /** i18n key under `forgePanel.traits.*` for known traits, or `null` for open unknown traits. */
  readonly labelKey: string | null;
  readonly fallbackLabel: string;
  readonly badgeVariant: ForgeBadgeSemanticVariant;
}

export interface ForgeWebInfo {
  readonly host: string;
  readonly referenceRepository: string;
}

// ── Static baseline mirroring `lyrel-protocol::forge_manifest` ───────────────

const DEFAULT_FORGE_LOGIC_DEFINITIONS: readonly ForgeLogicDefinition[] = [
  {
    id: "github",
    displayName: "GitHub",
    adapterFamily: "github",
    changeRequestAbbrev: "PR",
    changeRequestNoun: "pull request",
    changeRequestNumberPrefix: "#",
    issueNumberPrefix: "#",
    iconKind: "github",
    signIn: {
      cli: "gh",
      loginArgs: ["auth", "login"],
      hostFlag: "--hostname",
      commandHint: "gh auth login",
    },
    cloudHosts: ["github.com", "www.github.com"],
  },
  {
    id: "gitlab",
    displayName: "GitLab",
    adapterFamily: "gitlab",
    changeRequestAbbrev: "MR",
    changeRequestNoun: "merge request",
    changeRequestNumberPrefix: "!",
    issueNumberPrefix: "#",
    iconKind: "gitlab",
    signIn: {
      cli: "glab",
      loginArgs: ["auth", "login"],
      hostFlag: "--hostname",
      commandHint: "glab auth login",
    },
    cloudHosts: ["gitlab.com"],
  },
  {
    id: "gitea",
    displayName: "Gitea",
    adapterFamily: "gitea",
    changeRequestAbbrev: "PR",
    changeRequestNoun: "pull request",
    changeRequestNumberPrefix: "#",
    issueNumberPrefix: "#",
    iconKind: "gitea",
    signIn: {
      cli: "tea",
      loginArgs: ["login", "add"],
      hostFlag: "--url",
      commandHint: "tea login add",
    },
    cloudHosts: ["gitea.com"],
  },
  {
    id: "forgejo",
    displayName: "Forgejo",
    adapterFamily: "gitea",
    changeRequestAbbrev: "PR",
    changeRequestNoun: "pull request",
    changeRequestNumberPrefix: "#",
    issueNumberPrefix: "#",
    iconKind: "forgejo",
    signIn: {
      cli: "tea",
      loginArgs: ["login", "add"],
      hostFlag: "--url",
      commandHint: "tea login add",
    },
    cloudHosts: ["next.forgejo.org"],
  },
  {
    id: "codeberg",
    displayName: "Codeberg",
    adapterFamily: "gitea",
    changeRequestAbbrev: "PR",
    changeRequestNoun: "pull request",
    changeRequestNumberPrefix: "#",
    issueNumberPrefix: "#",
    iconKind: "codeberg",
    signIn: {
      cli: "tea",
      loginArgs: ["login", "add"],
      hostFlag: "--url",
      commandHint: "tea login add",
    },
    cloudHosts: ["codeberg.org"],
  },
];

const FALLBACK_FORGE_DEF: ForgeLogicDefinition = DEFAULT_FORGE_LOGIC_DEFINITIONS[0];

const forgeLogicRegistry = new Map<string, ForgeLogicDefinition>();
for (const def of DEFAULT_FORGE_LOGIC_DEFINITIONS) {
  forgeLogicRegistry.set(def.id, def);
}

/** Registers or overrides a **Forge** logic entry keyed by lowercase brand id. */
export function registerForgeLogic(def: ForgeLogicDefinition): void {
  const key = def.id.trim().toLowerCase();
  if (!key) return;
  forgeLogicRegistry.set(key, {
    ...def,
    id: key,
    signIn: {
      ...def.signIn,
      loginArgs: [...def.signIn.loginArgs],
    },
    cloudHosts: [...def.cloudHosts],
  });
}

/** Hydrates the brand metadata registry from `HostApi.forgeDefinitions()`. */
export function hydrateForgeDefinitions(defs: readonly ForgeLogicDefinition[]): void {
  for (const def of defs) {
    registerForgeLogic(def);
  }
}

/** Returns the registered logic definition for `brandId` (falling back safely to GitHub PR defaults). */
export function getForgeLogic(brandId?: string | null): ForgeLogicDefinition {
  if (!brandId) return FALLBACK_FORGE_DEF;
  const key = brandId.trim().toLowerCase();
  return forgeLogicRegistry.get(key) ?? FALLBACK_FORGE_DEF;
}

/** Lists all registered **Forge** logic definitions. */
export function listForgeLogic(): readonly ForgeLogicDefinition[] {
  return Array.from(forgeLogicRegistry.values());
}

/** Returns `"PR"` (GitHub/Gitea/Forgejo/Codeberg) or `"MR"` (GitLab). */
export function getChangeRequestAbbrev(brandId?: string | null): string {
  return getForgeLogic(brandId).changeRequestAbbrev;
}

/** Returns `"pull request"` or `"merge request"`. */
export function getChangeRequestNoun(brandId?: string | null): string {
  return getForgeLogic(brandId).changeRequestNoun;
}

/** Formats a **Change request** number with its brand prefix (`#123` or `!123`). */
export function formatChangeRequestRef(brandId: string | null | undefined, number: number): string {
  const prefix = getForgeLogic(brandId).changeRequestNumberPrefix;
  return `${prefix}${number}`;
}

/** Formats a fork-aware `forgeWeb` reference (`upstream/core#42` or `upstream/app!7`). */
export function formatForgeWebRef(status: {
  readonly forge: string | null;
  readonly repository: string | null;
  readonly forgeWeb: ForgeWebInfo | null;
  readonly pullRequest: { readonly number: number; readonly reference: string } | null;
  readonly changeRequestNumberPrefix: string;
}): string | null {
  const pr = status.pullRequest;
  if (!pr) return null;
  const repo = status.forgeWeb?.referenceRepository || status.repository || "";
  const prefix = status.changeRequestNumberPrefix || getForgeLogic(status.forge).changeRequestNumberPrefix;
  const ref = pr.reference && (pr.reference.startsWith("#") || pr.reference.startsWith("!"))
    ? pr.reference
    : `${prefix}${pr.number}`;
  return repo ? `${repo}${ref}` : ref;
}

/** Builds a CLI sign-in command hint for cloud or self-hosted **Forge** instances. */
export function getForgeSignInHint(brandId?: string | null, host?: string | null): string {
  const def = getForgeLogic(brandId);
  const trimmedHost = host?.trim();
  if (!trimmedHost) {
    return def.signIn.commandHint;
  }
  const normalizedHost = trimmedHost.replace(/^https?:\/\//i, "").replace(/\/.*$/, "").toLowerCase();
  if (def.cloudHosts.some((h) => h.toLowerCase() === normalizedHost) && !trimmedHost.includes("://")) {
    return def.signIn.commandHint;
  }
  return `${def.signIn.commandHint} ${def.signIn.hostFlag} ${trimmedHost}`;
}

/** Resolves display metadata for open CI check `traits` (`manual`, `action_required`, `warning`, ...). */
export function getCheckTraitMeta(rawTrait: string): ForgeCheckTraitMeta {
  const norm = rawTrait.trim().toLowerCase();
  if (norm === "manual") {
    return {
      trait: rawTrait,
      labelKey: "forgePanel.traits.manual",
      fallbackLabel: "Manual",
      badgeVariant: "info",
    };
  }
  if (norm === "action_required") {
    return {
      trait: rawTrait,
      labelKey: "forgePanel.traits.actionRequired",
      fallbackLabel: "Action required",
      badgeVariant: "warning",
    };
  }
  if (norm === "warning") {
    return {
      trait: rawTrait,
      labelKey: "forgePanel.traits.warning",
      fallbackLabel: "Warning",
      badgeVariant: "warning",
    };
  }
  return {
    trait: rawTrait,
    labelKey: null,
    fallbackLabel: rawTrait,
    badgeVariant: "outline",
  };
}
