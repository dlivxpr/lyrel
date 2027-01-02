/** Pure display sorting, label formatting, and status summary helpers for Provider settings. */
import { t } from "nsh/i18n";
import type { AvailableProviderDto } from "lyrel-native";
import type { ProviderCatalogSnapshot } from "../../../composer/draft_options";
import type { ProviderStatusProjection } from "../../../providers/auth_status_projection";
import type { CustomCommandProblem } from "../../../providers/custom_acp_codec";

export type MaybeAccessor<T> = T | (() => T);

export function resolveProp<T>(val: MaybeAccessor<T>): T {
  return typeof val === "function" ? (val as () => T)() : val;
}

const PROVIDER_DISPLAY_NAMES: Record<string, string> = {
  claude: "Claude",
  codex: "Codex",
  copilot: "Copilot",
  opencode: "OpenCode",
  pi: "Pi",
  omp: "Oh My Pi",
  antigravity: "Antigravity",
  cursor: "Cursor",
  kimi: "Kimi",
  goose: "Goose",
  hermes: "Hermes",
  kiro: "Kiro",
  vibe: "Mistral Vibe",
  "mistral-vibe": "Mistral Vibe",
  muse: "Muse Code",
  "muse-code": "Muse Code",
  trae: "Trae",
  traecli: "Trae",
  fx: "fx",
  hoplite: "Hoplite",
};

const CANONICAL_PROVIDER_ORDER: readonly string[] = [
  "claude",
  "codex",
  "copilot",
  "opencode",
  "pi",
  "omp",
  "kimi",
  "cursor",
  "goose",
  "kiro",
  "antigravity",
  "vibe",
  "mistral-vibe",
  "muse",
  "muse-code",
  "trae",
  "fx",
  "hermes",
  "hoplite",
];

function canonicalRank(id: string): number {
  const lower = id.toLowerCase();
  if (lower === "mock" || lower === "mock-slow") return 10_000;
  const idx = CANONICAL_PROVIDER_ORDER.indexOf(lower);
  return idx >= 0 ? idx : 1_000;
}

/** Sorts providers into persisted preference order, falling back to canonical order with `mock` last. */
export function sortProvidersForDisplay(
  list: readonly AvailableProviderDto[],
  persistedOrder?: readonly string[] | null,
): AvailableProviderDto[] {
  const orderMap = new Map<string, number>();
  if (persistedOrder && persistedOrder.length > 0) {
    persistedOrder.forEach((id, idx) => {
      const key = id.trim().toLowerCase();
      if (key && !orderMap.has(key)) orderMap.set(key, idx);
    });
  }
  return list
    .filter((p): p is AvailableProviderDto => Boolean(p && typeof p.provider === "string"))
    .sort((a, b) => {
      const oa = orderMap.get(a.provider.toLowerCase());
      const ob = orderMap.get(b.provider.toLowerCase());
      if (oa !== undefined && ob !== undefined && oa !== ob) return oa - ob;
      if (oa !== undefined && ob === undefined) {
        const rb = canonicalRank(b.provider);
        return rb >= 10_000 ? -1 : -1;
      }
      if (ob !== undefined && oa === undefined) {
        const ra = canonicalRank(a.provider);
        return ra >= 10_000 ? 1 : 1;
      }
      const ra = canonicalRank(a.provider);
      const rb = canonicalRank(b.provider);
      if (ra !== rb) return ra - rb;
      return formatProviderName(a).localeCompare(formatProviderName(b));
    });
}

export function formatProviderName(p: AvailableProviderDto | null | undefined): string {
  if (!p || typeof p.provider !== "string" || !p.provider) return "";
  const mapped = PROVIDER_DISPLAY_NAMES[p.provider.toLowerCase()];
  if (mapped) return mapped;
  if (p.label && p.label !== p.provider) return p.label;
  if (p.displayName && p.displayName !== p.provider) return p.displayName;
  return p.provider.charAt(0).toUpperCase() + p.provider.slice(1);
}

export function iconProviderFor(p: AvailableProviderDto | null | undefined): string {
  if (!p || typeof p.provider !== "string") return "";
  if (p.extends && p.extends !== "acp") return p.extends;
  return p.provider;
}

export function formatRefreshPolicyLabel(policy: string): string {
  if (policy === "on_demand") return t("settings.providers.refreshPolicyOnDemand");
  if (policy === "background") return t("settings.providers.refreshPolicyBackground");
  return policy;
}

export function statusPillLabel(status: ProviderStatusProjection): string {
  switch (status.kind) {
    case "checking":
      return t("settings.providers.installation.checking");
    case "updating":
      return status.latestVersion
        ? t("settings.providers.list.updatingTo", { version: status.latestVersion })
        : t("settings.providers.installation.updating");
    case "notInstalled":
      return t("settings.providers.statuses.notInstalled");
    case "disabled":
      return t("settings.providers.statuses.disabled");
    case "requiresSetup":
      return t("settings.providers.statuses.requiresSetup");
    case "error":
      return t("settings.providers.statuses.unavailable");
    case "updateAvailable":
      return t("settings.providers.installation.updateAvailable");
    case "available":
      return t("settings.providers.statuses.available");
  }
}

export function rowHintFor(
  p: AvailableProviderDto,
  status: ProviderStatusProjection,
  snap: ProviderCatalogSnapshot | undefined,
): { text: string; tone: "muted" | "error" | "info" } {
  switch (status.kind) {
    case "checking":
      return { text: t("settings.providers.installation.checking"), tone: "muted" };
    case "updating":
      return {
        text: status.latestVersion
          ? t("settings.providers.list.updatingTo", { version: status.latestVersion })
          : t("settings.providers.installation.updating"),
        tone: "info",
      };
    case "notInstalled":
      return { text: t("settings.providers.statuses.notInstalled"), tone: "muted" };
    case "disabled":
      return { text: t("settings.providers.statuses.disabled"), tone: "muted" };
    case "requiresSetup":
      return { text: t("settings.providers.statuses.requiresSetup"), tone: "muted" };
    case "error":
      return {
        text:
          status.errorMessage ??
          t("settings.providers.diagnostic.unknownError"),
        tone: "error",
      };
    case "updateAvailable": {
      const parts = [
        t("settings.providers.installation.updateAvailable"),
        status.latestVersion ?? status.version,
      ].filter(Boolean);
      return { text: parts.join(" · "), tone: "info" };
    }
    case "available": {
      const modelLabel =
        status.modelCount === 1
          ? t("settings.providers.models.one")
          : status.modelCount > 1
            ? t("settings.providers.models.many", { count: status.modelCount })
            : null;
      if (!snap && p.catalogRefresh === "on_demand") {
        return {
          text: status.version
            ? `${status.version} · ${t("settingsProviders.catalogNotProbed")}`
            : t("settingsProviders.catalogNotProbed"),
          tone: "muted",
        };
      }
      const parts = [status.version, modelLabel].filter(Boolean);
      return {
        text: parts.length > 0 ? parts.join(" · ") : t("settings.providers.statuses.available"),
        tone: "muted",
      };
    }
  }
}

export function customCommandProblemText(problem: CustomCommandProblem): string {
  switch (problem) {
    case "empty":
      return t("settings.providers.customCommand.invalidCommand");
    case "unclosedQuote":
      return t("settings.providers.customCommand.problems.unclosedQuote");
    case "emptyArgument":
      return t("settings.providers.customCommand.problems.emptyArgument");
    case "homePath":
      return t("settings.providers.customCommand.problems.homePath");
    case "assignment":
      return t("settings.providers.customCommand.problems.assignment");
  }
}
