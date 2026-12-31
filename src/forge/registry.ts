/**
 * Pure-logic multi-**Forge** registry & protocol response normalizers.
 *
 * ZERO UI imports — safe to import from tests, background helpers, and view
 * layers alike. Implements the client-side logic half of Lyrel's 3-place Forge
 * registration architecture:
 * 1. Protocol manifest (`lyrel-protocol::forge_manifest::FORGE_DEFINITIONS`)
 * 2. Client pure-logic registry (this module)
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

export interface ForgeCiCheckView {
  readonly name: string;
  readonly state: string;
  readonly conclusion: string | null;
  readonly status: string | null;
  readonly url: string | null;
  readonly detailsUrl: string | null;
  readonly summary: string | null;
  readonly checkId: string | null;
  readonly traits: readonly string[];
}

export interface ForgeChangeRequestView {
  readonly number: number;
  readonly reference: string;
  readonly title: string;
  readonly url: string;
  readonly state: string;
  readonly draft: boolean;
  readonly headRef: string | null;
  readonly headSha: string | null;
  readonly baseRef: string | null;
  readonly mergeable: boolean | null;
  readonly autoMergeEnabled: boolean;
  readonly autoMergeMethod: string | null;
  readonly author: string | null;
  readonly checks: readonly ForgeCiCheckView[];
  readonly forgeSpecific: Record<string, unknown> | null;
}

export interface ForgeStatusView {
  readonly forge: string | null;
  readonly adapterFamily: string | null;
  readonly displayName: string | null;
  readonly changeRequestAbbrev: string;
  readonly changeRequestNumberPrefix: string;
  readonly host: string | null;
  readonly repository: string | null;
  readonly forgeWeb: ForgeWebInfo | null;
  readonly authenticated: boolean;
  readonly probeBlocked: boolean;
  readonly pullRequest: ForgeChangeRequestView | null;
  readonly forgeSpecific: Record<string, unknown> | null;
  readonly error: string | null;
  readonly autoArchivedWorkspaces: readonly string[];
}

export interface ForgeTimelineItem {
  readonly id: string;
  readonly kind: "comment" | "review" | "commit" | "event";
  readonly author: string | null;
  readonly state: string | null;
  readonly body: string;
  readonly createdAt: string | null;
}

export interface ForgeSearchItem {
  readonly number: number;
  readonly reference: string;
  readonly title: string;
  readonly url: string;
  readonly state: string;
  readonly draft: boolean;
  readonly headRef: string | null;
  readonly author: string | null;
}

export interface ForgeSearchResponseView {
  readonly forge: string | null;
  readonly items: readonly ForgeSearchItem[];
}

export interface ForgeCheckDetailsView {
  readonly forge: string | null;
  readonly traits: readonly string[];
  readonly status: string | null;
  readonly conclusion: string | null;
  readonly title: string | null;
  readonly summary: string | null;
  readonly url: string | null;
  readonly rawText: string | null;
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

/** Hydrates the pure-logic registry from `HostApi.forgeDefinitions()`. */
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
export function formatForgeWebRef(status: Pick<
  ForgeStatusView,
  "forge" | "repository" | "forgeWeb" | "pullRequest" | "changeRequestNumberPrefix"
>): string | null {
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

// ── Internal JSON helpers (zero throw on malformed input) ────────────────────

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function unwrapPayload(raw: unknown): Record<string, unknown> {
  if (!isRecord(raw)) return {};
  return isRecord(raw.payload) ? raw.payload : raw;
}

function asStr(v: unknown): string | null {
  return typeof v === "string" && v.trim().length > 0 ? v : null;
}

function asBool(v: unknown): boolean | null {
  return typeof v === "boolean" ? v : null;
}

function asNum(v: unknown): number | null {
  if (typeof v === "number" && Number.isFinite(v)) return v;
  if (typeof v === "string") {
    const cleaned = v.trim().replace(/^[#!]/, "");
    const n = Number(cleaned);
    if (Number.isFinite(n) && cleaned.length > 0) return n;
  }
  return null;
}

function asStrArray(v: unknown): string[] {
  if (!Array.isArray(v)) return [];
  return v.filter((item): item is string => typeof item === "string" && item.trim().length > 0);
}

function extractAuthorName(raw: unknown): string | null {
  if (typeof raw === "string") return asStr(raw);
  if (isRecord(raw)) {
    return asStr(raw.login) ?? asStr(raw.username) ?? asStr(raw.name) ?? null;
  }
  return null;
}

function normalizeCrState(rawState: unknown, draft: boolean, merged = false): string {
  if (merged) return "merged";
  const s = (asStr(rawState) ?? "open").toLowerCase();
  if (s === "merged") return "merged";
  if (s === "closed") return "closed";
  if (draft || s === "draft") return "draft";
  return "open";
}

function parseCheck(item: unknown): ForgeCiCheckView | null {
  if (!isRecord(item)) return null;
  const name = asStr(item.name) ?? asStr(item.context) ?? "check";
  const state = (asStr(item.state) ?? asStr(item.status) ?? "pending").toLowerCase();
  const checkId = item.checkId !== undefined && item.checkId !== null
    ? String(item.checkId)
    : item.id !== undefined && item.id !== null
      ? String(item.id)
      : null;
  return {
    name,
    state,
    conclusion: asStr(item.conclusion),
    status: asStr(item.status),
    url: asStr(item.url) ?? asStr(item.detailsUrl),
    detailsUrl: asStr(item.detailsUrl) ?? asStr(item.url),
    summary: asStr(item.summary) ?? asStr(item.description),
    checkId,
    traits: asStrArray(item.traits),
  };
}

function parseChangeRequest(raw: unknown, brandId: string | null): ForgeChangeRequestView | null {
  if (!isRecord(raw)) return null;
  const number = asNum(raw.number) ?? asNum(raw.iid);
  if (number === null) return null;
  const def = getForgeLogic(brandId);
  const reference = asStr(raw.reference) ?? formatChangeRequestRef(def.id, number);
  const draft = asBool(raw.draft) ?? asBool(raw.isDraft) ?? false;
  const checksRaw = Array.isArray(raw.checks) ? raw.checks : [];
  const checks: ForgeCiCheckView[] = [];
  for (const c of checksRaw) {
    const parsed = parseCheck(c);
    if (parsed) checks.push(parsed);
  }
  return {
    number,
    reference,
    title: typeof raw.title === "string" ? raw.title : "",
    url: typeof raw.url === "string" ? raw.url : "",
    state: normalizeCrState(raw.state, draft),
    draft,
    headRef: asStr(raw.headRef) ?? asStr(raw.headRefName) ?? asStr(raw.source_branch),
    headSha: asStr(raw.headSha) ?? asStr(raw.headRefOid) ?? asStr(raw.sha),
    baseRef: asStr(raw.baseRef) ?? asStr(raw.baseRefName) ?? asStr(raw.target_branch),
    mergeable: asBool(raw.mergeable),
    autoMergeEnabled: asBool(raw.autoMergeEnabled) ?? false,
    autoMergeMethod: asStr(raw.autoMergeMethod),
    author: extractAuthorName(raw.author),
    checks,
    forgeSpecific: isRecord(raw.forgeSpecific) ? raw.forgeSpecific : null,
  };
}

/** Parses `checkout_pr_status_response` from `lyrel-daemon`. */
export function parseForgeStatus(raw: unknown): ForgeStatusView {
  const p = unwrapPayload(raw);
  const forge = asStr(p.forge);
  const def = getForgeLogic(forge);
  const webRaw = p.forgeWeb;
  const forgeWeb: ForgeWebInfo | null = isRecord(webRaw)
    ? {
        host: asStr(webRaw.host) ?? asStr(p.host) ?? "",
        referenceRepository: asStr(webRaw.referenceRepository) ?? asStr(p.repository) ?? "",
      }
    : null;
  return {
    forge,
    adapterFamily: asStr(p.adapterFamily) ?? (forge ? def.adapterFamily : null),
    displayName: asStr(p.displayName) ?? (forge ? def.displayName : null),
    changeRequestAbbrev: asStr(p.changeRequestAbbrev) ?? def.changeRequestAbbrev,
    changeRequestNumberPrefix: asStr(p.changeRequestNumberPrefix) ?? def.changeRequestNumberPrefix,
    host: asStr(p.host),
    repository: asStr(p.repository),
    forgeWeb,
    authenticated: asBool(p.authenticated) ?? false,
    probeBlocked: asBool(p.probeBlocked) ?? false,
    pullRequest: parseChangeRequest(p.pullRequest, forge),
    forgeSpecific: isRecord(p.forgeSpecific) ? p.forgeSpecific : null,
    error: asStr(p.error),
    autoArchivedWorkspaces: asStrArray(p.autoArchivedWorkspaces),
  };
}

/** Normalizes `pull_request_timeline_response` across GitHub, GitLab, and Gitea/Forgejo/Codeberg. */
export function parseForgeTimeline(raw: unknown): ForgeTimelineItem[] {
  const p = unwrapPayload(raw);
  const tl = p.timeline;
  const items: ForgeTimelineItem[] = [];

  if (Array.isArray(tl)) {
    for (let i = 0; i < tl.length; i += 1) {
      const entry = tl[i];
      if (!isRecord(entry)) continue;
      const rawType = (asStr(entry.type) ?? "comment").toLowerCase();
      const kind: ForgeTimelineItem["kind"] =
        rawType === "review"
          ? "review"
          : rawType === "commit"
            ? "commit"
            : rawType === "comment" || rawType === "note"
              ? "comment"
              : "event";
      const body = asStr(entry.body) ?? asStr(entry.message) ?? asStr(entry.content) ?? "";
      items.push({
        id: entry.id !== undefined && entry.id !== null ? String(entry.id) : `tl_${i}`,
        kind,
        author: extractAuthorName(entry.author ?? entry.user),
        state: asStr(entry.state),
        body,
        createdAt: asStr(entry.createdAt) ?? asStr(entry.created_at) ?? asStr(entry.updated_at),
      });
    }
    return items;
  }

  if (isRecord(tl)) {
    if (Array.isArray(tl.comments)) {
      for (let i = 0; i < tl.comments.length; i += 1) {
        const c = tl.comments[i];
        if (!isRecord(c)) continue;
        items.push({
          id: c.id !== undefined && c.id !== null ? String(c.id) : `comment_${i}`,
          kind: "comment",
          author: extractAuthorName(c.author ?? c.user),
          state: null,
          body: asStr(c.body) ?? "",
          createdAt: asStr(c.createdAt) ?? asStr(c.created_at),
        });
      }
    }
    if (Array.isArray(tl.reviews)) {
      for (let i = 0; i < tl.reviews.length; i += 1) {
        const r = tl.reviews[i];
        if (!isRecord(r)) continue;
        items.push({
          id: r.id !== undefined && r.id !== null ? String(r.id) : `review_${i}`,
          kind: "review",
          author: extractAuthorName(r.author ?? r.user),
          state: asStr(r.state),
          body: asStr(r.body) ?? (asStr(r.state) ?? ""),
          createdAt: asStr(r.submittedAt) ?? asStr(r.createdAt),
        });
      }
    }
    if (Array.isArray(tl.commits)) {
      for (let i = 0; i < tl.commits.length; i += 1) {
        const cm = tl.commits[i];
        if (!isRecord(cm)) continue;
        const oid = asStr(cm.oid) ?? asStr(cm.sha) ?? "";
        const shortOid = oid ? oid.slice(0, 7) : "";
        const msg = asStr(cm.messageHeadline) ?? asStr(cm.message) ?? "";
        items.push({
          id: oid || `commit_${i}`,
          kind: "commit",
          author: extractAuthorName(cm.author),
          state: null,
          body: shortOid && msg ? `${shortOid} ${msg}` : shortOid || msg,
          createdAt: asStr(cm.committedDate) ?? asStr(cm.createdAt),
        });
      }
    }
  }

  return items;
}

/** Normalizes `forge.search.response` across GitHub, GitLab, and Gitea/Forgejo/Codeberg. */
export function parseForgeSearchResults(
  raw: unknown,
  fallbackBrand?: string | null,
): ForgeSearchResponseView {
  const p = unwrapPayload(raw);
  const forge = asStr(p.forge) ?? fallbackBrand ?? null;
  const arr = Array.isArray(p.results) ? p.results : [];
  const items: ForgeSearchItem[] = [];

  for (const entry of arr) {
    if (!isRecord(entry)) continue;
    const number = asNum(entry.number) ?? asNum(entry.iid) ?? asNum(entry.index);
    if (number === null) continue;
    const draft = asBool(entry.draft) ?? asBool(entry.isDraft) ?? false;
    const merged = asBool(entry.merged) ?? false;
    const headObj = isRecord(entry.head) ? entry.head : null;
    items.push({
      number,
      reference: asStr(entry.reference) ?? formatChangeRequestRef(forge, number),
      title: typeof entry.title === "string" ? entry.title : "",
      url: asStr(entry.url) ?? asStr(entry.web_url) ?? asStr(entry.html_url) ?? "",
      state: normalizeCrState(entry.state, draft, merged),
      draft,
      headRef:
        asStr(entry.headRef) ??
        asStr(entry.headRefName) ??
        asStr(entry.source_branch) ??
        (headObj ? asStr(headObj.ref) ?? asStr(headObj.label) : null),
      author: extractAuthorName(entry.author ?? entry.user),
    });
  }

  return { forge, items };
}

/** Normalizes `checkout.forge.get_check_details.response`. */
export function parseForgeCheckDetails(raw: unknown): ForgeCheckDetailsView {
  const p = unwrapPayload(raw);
  const forge = asStr(p.forge);
  const traits = asStrArray(p.traits);
  const details = p.details;
  if (isRecord(details)) {
    const output = isRecord(details.output) ? details.output : null;
    return {
      forge,
      traits,
      status: asStr(details.status) ?? asStr(details.state),
      conclusion: asStr(details.conclusion),
      title: output ? asStr(output.title) : asStr(details.name),
      summary: (output ? asStr(output.summary) : null) ?? asStr(details.description) ?? asStr(details.summary),
      url: asStr(details.html_url) ?? asStr(details.details_url) ?? asStr(details.web_url) ?? asStr(details.url),
      rawText: null,
    };
  }
  if (Array.isArray(details)) {
    const lines = details
      .map((item) => {
        if (!isRecord(item)) return null;
        const name = asStr(item.context) ?? asStr(item.name) ?? "check";
        const st = asStr(item.status) ?? asStr(item.state) ?? "";
        const desc = asStr(item.description) ?? asStr(item.summary) ?? "";
        return [name, st, desc].filter(Boolean).join(" · ");
      })
      .filter((s): s is string => Boolean(s));
    return {
      forge,
      traits,
      status: null,
      conclusion: null,
      title: null,
      summary: null,
      url: null,
      rawText: lines.length > 0 ? lines.join("\n") : null,
    };
  }
  return {
    forge,
    traits,
    status: null,
    conclusion: null,
    title: null,
    summary: null,
    url: null,
    rawText: null,
  };
}

export interface ParsedForgeRpcError {
  readonly daemonCode: string | null;
  readonly code: string | null;
  readonly message: string;
  readonly isNoRemote: boolean;
}

/**
 * Extracts structured daemon error code and user-friendly message from RPC errors,
 * preventing raw serialized JSON blobs (`RPC_ERROR: {...}`) from leaking into the UI.
 */
export function parseForgeRpcError(err: unknown): ParsedForgeRpcError {
  const raw = err instanceof Error ? err.message : String(err ?? "");
  const jsonStart = raw.indexOf("{");
  if (jsonStart >= 0) {
    try {
      const parsed = JSON.parse(raw.slice(jsonStart)) as Record<string, unknown>;
      const daemonCode = typeof parsed.daemonCode === "string" ? parsed.daemonCode : null;
      const code = typeof parsed.code === "string" ? parsed.code : null;
      const msg = typeof parsed.message === "string" ? parsed.message.trim() : "";
      const isNoRemote =
        daemonCode === "forge_not_detected" ||
        msg.toLowerCase().includes("no supported forge remote");
      return {
        daemonCode,
        code,
        message: msg || raw.replace(/^Error:\s*/i, "").replace(/^RPC_ERROR:\s*/i, "").trim(),
        isNoRemote,
      };
    } catch {
      // Fall back to prefix stripping below.
    }
  }
  const cleaned = raw.replace(/^Error:\s*/i, "").replace(/^RPC_ERROR:\s*/i, "").trim();
  const isNoRemote =
    cleaned.includes("forge_not_detected") ||
    cleaned.toLowerCase().includes("no supported forge remote");
  return {
    daemonCode: isNoRemote ? "forge_not_detected" : null,
    code: null,
    message: cleaned,
    isNoRemote,
  };
}
